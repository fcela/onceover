//! Fit the Paddock regression recipe for CPU prediction and anomaly scoring.

use paddock_engine::tabular::TabularBackend;
use paddock_models::kumo::recipe::{Cell, Fitted, MAX_ESTIMATORS, RawTable};
use paddock_models::kumo::{Table, Task};
use rayon::prelude::*;

use super::{Context, CpuKumo};

pub(crate) const QUANTILES: usize = 999;
pub(crate) const SCORE_QUANTILES: [usize; 3] = [49, 499, 949];

pub(crate) struct FittedContext {
    recipe: Fitted,
    contexts: Vec<Context>,
}

impl CpuKumo {
    pub(crate) fn fit_recipe(
        &mut self,
        table: &RawTable,
        estimators: usize,
        seed: u64,
    ) -> Result<FittedContext, String> {
        let mut recipe = Fitted::fit(table, &Task::Regression, estimators, seed)?;
        let cache_bytes = recipe.resident_bytes()
            + recipe
                .members
                .iter()
                .map(|member| self.context_bytes(recipe.context_rows, member.categorical.len()))
                .sum::<u64>();
        if cache_bytes > self.cache_budget() {
            return Err("fitted ensemble exceeds the context-cache budget; reduce context, columns or estimators".into());
        }
        let tables: Vec<_> = recipe
            .members
            .iter()
            .map(|member| Table {
                x: &member.context,
                y: &member.y,
                categorical: &member.categorical,
                query_rows: 0,
            })
            .collect();
        let (contexts, _) = self.fit_many(&tables)?;
        for member in &mut recipe.members {
            member.context = Vec::new();
            member.y = Vec::new();
        }
        Ok(FittedContext { recipe, contexts })
    }

    pub(crate) fn query_recipe(
        &mut self,
        fitted: &FittedContext,
        query: &[Vec<Cell>],
    ) -> Result<Vec<[f32; 3]>, String> {
        let outputs = self.query_outputs(fitted, query)?;
        // Paddock also checks the unselected tails for overflow after
        // the inverse target transform and ensemble trimming.
        let safe_abs = ((f64::from(f32::MAX) - fitted.recipe.target_mean.abs())
            / fitted.recipe.target_scale) as f32;
        if outputs
            .iter()
            .any(|output| output.iter().any(|v| v.abs() >= safe_abs))
        {
            return fitted
                .recipe
                .reduce(&outputs, &Task::Regression, query.len())
                .map(|full| {
                    full.chunks_exact(QUANTILES)
                        .map(|row| SCORE_QUANTILES.map(|index| row[index]))
                        .collect()
                });
        }
        Ok(self
            .workers
            .install(|| reduce_selected(&fitted.recipe, outputs, query.len())))
    }

    pub(crate) fn query_full_recipe(
        &mut self,
        fitted: &FittedContext,
        query: &[Vec<Cell>],
    ) -> Result<Vec<f32>, String> {
        let outputs = self.query_outputs(fitted, query)?;
        fitted
            .recipe
            .reduce(&outputs, &Task::Regression, query.len())
    }

    fn query_outputs(
        &mut self,
        fitted: &FittedContext,
        query: &[Vec<Cell>],
    ) -> Result<Vec<Vec<f32>>, String> {
        fitted.recipe.validate_query(query)?;
        let transformed: Vec<_> = fitted
            .recipe
            .members
            .iter()
            .map(|member| member.transform(query))
            .collect();
        let inputs: Vec<_> = transformed.iter().map(Vec::as_slice).collect();
        let outputs: Vec<_> = self
            .query_many(&fitted.contexts, &inputs, query.len())?
            .into_iter()
            .map(|output| output.values)
            .collect();
        if outputs.len() != fitted.recipe.members.len()
            || outputs
                .iter()
                .any(|output| output.len() != query.len() * QUANTILES)
        {
            return Err("unexpected Kumo regression output shape".into());
        }
        Ok(outputs)
    }
}

fn reduce_selected(recipe: &Fitted, outputs: Vec<Vec<f32>>, query_rows: usize) -> Vec<[f32; 3]> {
    let [lower, middle, upper] = SCORE_QUANTILES;
    let members: Vec<Vec<[f32; 3]>> = outputs
        .into_par_iter()
        .zip(&recipe.members)
        .map(|(mut output, member)| {
            output
                .par_chunks_exact_mut(QUANTILES)
                .with_min_len(32)
                .map(|row| {
                    // The affine inverse target transform is monotone.
                    // Pick the three order statistics before transforming
                    // them, reversing their order for negative target signs.
                    let (low, median, high) = row.select_nth_unstable_by(middle, f32::total_cmp);
                    let lower = *low.select_nth_unstable_by(lower, f32::total_cmp).1;
                    let upper = *high
                        .select_nth_unstable_by(upper - middle - 1, f32::total_cmp)
                        .1;
                    let ordered = if member.target_sign < 0.0 {
                        [upper, *median, lower]
                    } else {
                        [lower, *median, upper]
                    };
                    ordered.map(|value| {
                        (f64::from(value) * member.target_sign * recipe.target_scale
                            + recipe.target_mean) as f32
                    })
                })
                .collect()
        })
        .collect();
    let count = members.len();
    let cut = count / 5;
    (0..query_rows)
        .map(|index| {
            std::array::from_fn(|quantile| {
                let mut values = [0.0; MAX_ESTIMATORS];
                let values = &mut values[..count];
                for (dest, source) in values.iter_mut().zip(&members) {
                    *dest = source[index][quantile];
                }
                if cut > 0 {
                    values.sort_by(f32::total_cmp);
                }
                let trimmed = &values[cut..count - cut];
                (trimmed.iter().map(|&value| f64::from(value)).sum::<f64>() / trimmed.len() as f64)
                    as f32
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_quantiles_match_the_paddock_reducer() {
        let raw = RawTable {
            context: (0..32)
                .map(|value| vec![Cell::Number(value as f64)])
                .collect(),
            targets: (0..32)
                .map(|value| Cell::Number(2.0 * value as f64 - 10.0))
                .collect(),
            categorical: vec![false],
        };
        let rows = 3;
        for estimators in [1, 4, 6, MAX_ESTIMATORS] {
            let fitted = Fitted::fit(&raw, &Task::Regression, estimators, 10).unwrap();
            let outputs: Vec<Vec<f32>> = (0..estimators)
                .map(|member| {
                    (0..rows * QUANTILES)
                        .map(|index| (index * (member + 3) % 1291) as f32 / 32.0 - 20.0)
                        .collect()
                })
                .collect();
            let full = fitted.reduce(&outputs, &Task::Regression, rows).unwrap();
            let expected: Vec<_> = full
                .chunks_exact(QUANTILES)
                .map(|row| SCORE_QUANTILES.map(|index| row[index]))
                .collect();
            assert_eq!(reduce_selected(&fitted, outputs, rows), expected);
        }
    }
}
