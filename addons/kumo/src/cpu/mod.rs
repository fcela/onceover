//! Native CPU inference for NVIDIA's small Kumo Tabular model.
//!
//! The forward pass follows the NVIDIA SDM and Paddock implementations.
//! See `licenses/Kumo-NOTICE.md` for source attribution.

pub(crate) mod layers;
pub(crate) mod math;
pub(crate) mod recipe;

use std::path::Path;

use paddock_engine::tabular::{Info, Output, TabularBackend};
use paddock_models::kumo::{KumoConfig, Table, Task};
use paddock_models::safetensors::ShardedSafetensors;
use rayon::prelude::*;

use layers::{Block, KeyValues, Linear, Scaling, Weights, take};
use math::{Matrix, fourier, gelu, multiply, rms_norm};

const READOUT_TOKENS: usize = 4;
// Limit concurrent scratch space on wide tables and large context sets.
const QUERY_TILE_CELLS: usize = 4_096;
const MAX_PARALLEL_CELLS: usize = 32_768;

pub(crate) struct CpuKumo {
    config: KumoConfig,
    weight_bytes: u64,
    row_embedding: RowEmbedding,
    context_layers: Vec<Block>,
    target_weight: Vec<f32>,
    norm: Vec<f32>,
    head_in: Linear,
    head_out: Linear,
    workers: rayon::ThreadPool,
}

pub(crate) struct Context {
    rows: usize,
    categorical: Vec<bool>,
    means: Vec<f32>,
    columns: Vec<KeyValues>,
    layers: Vec<KeyValues>,
}

pub(crate) struct EpiclTrunkContext {
    pub(crate) categorical: Vec<bool>,
    pub(crate) means: Vec<f32>,
    pub(crate) columns: Vec<KeyValues>,
    pub(crate) frozen_kv: Vec<KeyValues>,
    pub(crate) own_kv: Option<Vec<KeyValues>>,
    pub(crate) g_c: Vec<f32>,
    pub(crate) g_copies: Vec<f32>,
}

impl CpuKumo {
    pub(crate) fn num_heads(&self) -> usize {
        self.config.heads
    }

    pub(crate) fn num_layers(&self) -> usize {
        self.config.layers
    }

    pub(crate) fn workers(&self) -> &rayon::ThreadPool {
        &self.workers
    }

    /// Run the frozen Kumo trunk (row embedding + first `layers - unfreeze` ICL blocks)
    /// once on standardized context rows `(x_std, y_std)`, caching column/layer KV states
    /// and computing both `g_c` (labeled context) and `g_copies` (unlabeled copies of context).
    pub(crate) fn fit_epicl_trunk(
        &self,
        x_std: &[f32],
        y_std: &[f32],
        categorical: &[bool],
        unfreeze: usize,
        keep_kumo_own: bool,
    ) -> Result<EpiclTrunkContext, String> {
        let rows = y_std.len();
        let count = categorical.len();
        if rows < 2 || count == 0 || x_std.len() != rows * count {
            return Err("EpICL context shape is invalid".into());
        }
        if unfreeze == 0 || unfreeze > self.config.layers {
            return Err(format!(
                "EpICL unfreeze={unfreeze} out of range for Kumo layers={}",
                self.config.layers
            ));
        }
        let n_frozen = self.config.layers - unfreeze;
        let means: Vec<_> = (0..count)
            .map(|column| {
                let (sum, observed) = x_std
                    .chunks_exact(count)
                    .map(|row| row[column])
                    .filter(|value| !value.is_nan())
                    .fold((0.0f64, 0usize), |(sum, n), value| {
                        (sum + f64::from(value), n + 1)
                    });
                (sum / observed.max(1) as f64) as f32
            })
            .collect();
        let mut columns = Vec::with_capacity(self.config.embedding_layers);
        let mut features = self.row_embedding.encode(
            x_std,
            y_std,
            categorical,
            &means,
            ColumnCache::Fit(&mut columns),
        );
        for (row, &label) in features.chunks_exact_mut(self.config.hidden).zip(y_std) {
            for (value, &weight) in row.iter_mut().zip(&self.target_weight) {
                *value += label * weight;
            }
        }
        let mut frozen_kv = Vec::with_capacity(n_frozen);
        for layer in &self.context_layers[..n_frozen] {
            let cache = layer.key_values(features.clone(), rows);
            features = layer.apply(features, rows, &cache);
            frozen_kv.push(cache);
        }
        let g_c = features;
        let own_kv = if keep_kumo_own {
            let mut h = g_c.clone();
            let mut kvs = Vec::with_capacity(unfreeze);
            for (i, layer) in self.context_layers[n_frozen..].iter().enumerate() {
                let cache = layer.key_values(h.clone(), rows);
                if i + 1 < unfreeze {
                    h = layer.apply(h, rows, &cache);
                }
                kvs.push(cache);
            }
            Some(kvs)
        } else {
            None
        };
        let mut ctx = EpiclTrunkContext {
            categorical: categorical.to_vec(),
            means,
            columns,
            frozen_kv,
            own_kv,
            g_c,
            g_copies: Vec::new(),
        };
        ctx.g_copies = self.query_epicl_trunk(&ctx, x_std, rows, unfreeze);
        Ok(ctx)
    }

    /// Run the frozen Kumo trunk on query rows against a cached `EpiclTrunkContext`.
    pub(crate) fn query_epicl_trunk(
        &self,
        ctx: &EpiclTrunkContext,
        x_std: &[f32],
        rows: usize,
        unfreeze: usize,
    ) -> Vec<f32> {
        let n_frozen = self.config.layers - unfreeze;
        let mut features = self.row_embedding.encode(
            x_std,
            &[],
            &ctx.categorical,
            &ctx.means,
            ColumnCache::Query(&ctx.columns),
        );
        for (layer, cache) in self.context_layers[..n_frozen].iter().zip(&ctx.frozen_kv) {
            features = layer.apply(features, rows, cache);
        }
        features
    }

    /// Run Kumo's own last `unfreeze` layers + quantile head on trunk query features `g_q`
    /// (for shared-trunk KumoEpi marginals without recomputing the frozen trunk).
    pub(crate) fn query_kumo_own_tail(
        &self,
        ctx: &EpiclTrunkContext,
        g_q: &[f32],
        rows: usize,
        unfreeze: usize,
    ) -> Result<Vec<f32>, String> {
        let own_kv = ctx
            .own_kv
            .as_ref()
            .ok_or_else(|| "Kumo own KV cache was not recorded for shared trunk".to_string())?;
        let n_frozen = self.config.layers - unfreeze;
        let mut h = g_q.to_vec();
        for (layer, cache) in self.context_layers[n_frozen..].iter().zip(own_kv) {
            h = layer.apply(h, rows, cache);
        }
        rms_norm(&mut h, &self.norm);
        let mut hidden = self.head_in.apply(&h);
        gelu(&mut hidden);
        let result = self.head_out.apply(&hidden);
        if result.iter().any(|value| !value.is_finite()) {
            return Err("Kumo shared-trunk quantile head produced nonfinite values".into());
        }
        Ok(result)
    }

    pub(crate) fn load(path: &Path) -> Result<Self, String> {
        let config = KumoConfig::read(path).map_err(|err| err.to_string())?;
        if config.size != "small" {
            return Err("The CPU backend supports Kumo Tabular Small models".into());
        }
        let tensors = ShardedSafetensors::open_dir(path).map_err(|err| err.to_string())?;
        let weight_bytes = config
            .validate_weights(&tensors)
            .map_err(|err| err.to_string())?;
        let mut weights = config
            .schema()
            .into_iter()
            .map(|(name, _)| {
                let (_, bytes) = tensors.bytes(&name).expect("validated Kumo tensor schema");
                let values = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(f32::from_le_bytes)
                    .collect();
                (name, values)
            })
            .collect::<Weights>();
        let row_embedding = RowEmbedding::load(&mut weights, &config);
        let context_layers = (0..config.layers)
            .map(|i| {
                Block::load(
                    &mut weights,
                    &format!("icl_block.layers.{i}"),
                    config.heads,
                    Scaling::Logarithmic,
                )
            })
            .collect();
        let threads = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .min(4);
        let workers = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("kumo-cpu-{i}"))
            .build()
            .map_err(|err| err.to_string())?;
        let target_weight = take(
            &mut weights,
            &format!("icl_block.{}.weight", target_name(&config.task)),
        );
        Ok(Self {
            config,
            weight_bytes,
            row_embedding,
            context_layers,
            target_weight,
            norm: take(&mut weights, "icl_block.norm.weight"),
            head_in: Linear::load(&mut weights, "icl_block.head.0"),
            head_out: Linear::load(&mut weights, "icl_block.head.2"),
            workers,
        })
    }

    fn fit_member(&self, table: &Table<'_>) -> Result<(Context, Output), String> {
        table.validate_context(&self.config.task)?;
        let rows = table.y.len();
        let count = table.categorical.len();
        let means: Vec<_> = (0..count)
            .map(|column| {
                let (sum, observed) = table
                    .x
                    .chunks_exact(count)
                    .map(|row| row[column])
                    .filter(|value| !value.is_nan())
                    .fold((0.0f64, 0usize), |(sum, n), value| {
                        (sum + f64::from(value), n + 1)
                    });
                (sum / observed.max(1) as f64) as f32
            })
            .collect();
        let mut columns = Vec::with_capacity(self.config.embedding_layers);
        let mut features = self.row_embedding.encode(
            table.x,
            table.y,
            table.categorical,
            &means,
            ColumnCache::Fit(&mut columns),
        );
        for (row, &label) in features.chunks_exact_mut(self.config.hidden).zip(table.y) {
            match &self.config.task {
                Task::Regression => {
                    for (value, &weight) in row.iter_mut().zip(&self.target_weight) {
                        *value += label * weight;
                    }
                }
                Task::Classification => {
                    let class = label as usize;
                    let start = class * self.config.hidden;
                    for (value, &weight) in row
                        .iter_mut()
                        .zip(&self.target_weight[start..start + self.config.hidden])
                    {
                        *value += weight;
                    }
                }
            }
        }
        let mut layers = Vec::with_capacity(self.config.layers);
        for (i, layer) in self.context_layers.iter().enumerate() {
            let cache = layer.key_values(features.clone(), rows);
            if i + 1 < self.context_layers.len() {
                features = layer.apply(features, rows, &cache);
            }
            layers.push(cache);
        }
        Ok((
            Context {
                rows,
                categorical: table.categorical.to_vec(),
                means,
                columns,
                layers,
            },
            output(Vec::new()),
        ))
    }

    fn check_query(context: &Context, values: &[f32], rows: usize) -> Result<(), String> {
        let count = context.categorical.len();
        if !(1..=1024).contains(&rows)
            || values.len() != rows * count
            || (context.rows + rows) * count > 131_072
            || values.iter().any(|value| value.is_infinite())
        {
            return Err(
                "Kumo query does not match the fitted context or exceeds its limits".into(),
            );
        }
        Ok(())
    }

    fn query_member(
        &self,
        context: &Context,
        values: &[f32],
        rows: usize,
    ) -> Result<Output, String> {
        Self::check_query(context, values, rows)?;
        if values.len() <= QUERY_TILE_CELLS {
            return self.predict_query(context, values, rows).map(output);
        }
        // Each row attends to the fitted context independently. Bound the
        // row embedding scratch per estimator on wide tables.
        let columns = context.categorical.len();
        let tile = (QUERY_TILE_CELLS / columns).max(1) * columns;
        let mut result = Vec::new();
        for chunk in values.chunks(tile) {
            result.extend(self.predict_query(context, chunk, chunk.len() / columns)?);
        }
        Ok(output(result))
    }

    fn predict_query(
        &self,
        context: &Context,
        values: &[f32],
        rows: usize,
    ) -> Result<Vec<f32>, String> {
        let mut features = self.row_embedding.encode(
            values,
            &[],
            &context.categorical,
            &context.means,
            ColumnCache::Query(&context.columns),
        );
        for (layer, cache) in self.context_layers.iter().zip(&context.layers) {
            features = layer.apply(features, rows, cache);
        }
        rms_norm(&mut features, &self.norm);
        let mut hidden = self.head_in.apply(&features);
        gelu(&mut hidden);
        let result = self.head_out.apply(&hidden);
        if result.iter().any(|value| !value.is_finite()) {
            return Err("Kumo CPU inference produced nonfinite quantiles".into());
        }
        Ok(result)
    }
}

fn target_name(task: &Task) -> &'static str {
    match task {
        Task::Classification => "y_emb",
        Task::Regression => "y_lin",
    }
}

fn output(values: Vec<f32>) -> Output {
    Output {
        values,
        gpu_seconds: 0.0,
        workspace_bytes: 0,
    }
}

impl TabularBackend for CpuKumo {
    type Context = Context;

    fn info(&self) -> Info {
        Info {
            config: self.config.clone(),
            weight_bytes: self.weight_bytes,
        }
    }

    fn cache_budget(&self) -> u64 {
        1 << 30
    }

    fn context_bytes(&self, rows: usize, columns: usize) -> u64 {
        let cfg = &self.config;
        let cell_cache = columns * cfg.embedding_layers * cfg.inducing * cfg.cell;
        let row_cache = cfg.layers * rows * cfg.hidden;
        (2 * size_of::<f32>() * (cell_cache + row_cache)) as u64
    }

    fn fit(&mut self, table: &Table<'_>) -> Result<(Context, Output), String> {
        #[cfg(not(target_os = "macos"))]
        {
            self.workers
                .install(|| math::parallel_fit(|| self.fit_member(table)))
        }
        #[cfg(target_os = "macos")]
        {
            self.fit_member(table)
        }
    }

    fn query(&mut self, context: &Context, values: &[f32], rows: usize) -> Result<Output, String> {
        Self::check_query(context, values, rows)?;
        if (rows < 256 && values.len() < 4_096) || self.workers.current_num_threads() == 1 {
            return self.predict_query(context, values, rows).map(output);
        }
        // Query rows attend only to their own row tokens and the fitted
        // context. Splitting the batch leaves that context and row order intact.
        let columns = context.categorical.len();
        let tile_rows = rows
            .div_ceil(self.workers.current_num_threads())
            .min((QUERY_TILE_CELLS / columns).max(1));
        let cells = tile_rows * columns;
        let batches: Vec<_> = self.workers.install(|| {
            values
                .par_chunks(cells)
                .map(|chunk| self.predict_query(context, chunk, chunk.len() / columns))
                .collect::<Result<_, _>>()
        })?;
        Ok(output(batches.into_iter().flatten().collect()))
    }

    fn fit_many(&mut self, inputs: &[Table<'_>]) -> Result<(Vec<Context>, Vec<Output>), String> {
        let pairs: Vec<_> = if inputs.len() > 1
            && inputs
                .iter()
                .all(|table| table.x.len() <= MAX_PARALLEL_CELLS)
        {
            self.workers.install(|| {
                inputs
                    .par_iter()
                    .map(|table| self.fit_member(table))
                    .collect::<Result<_, _>>()
            })?
        } else {
            inputs
                .iter()
                .map(|table| self.fit(table))
                .collect::<Result<_, _>>()?
        };
        Ok(pairs.into_iter().unzip())
    }

    fn query_many(
        &mut self,
        contexts: &[Context],
        inputs: &[&[f32]],
        rows: usize,
    ) -> Result<Vec<Output>, String> {
        if contexts.len() != inputs.len() {
            return Err("one context per member".into());
        }
        if let ([context], [values]) = (contexts, inputs) {
            return self.query(context, values, rows).map(|result| vec![result]);
        }
        self.workers.install(|| {
            contexts
                .par_iter()
                .zip(inputs)
                .map(|(context, values)| self.query_member(context, values, rows))
                .collect()
        })
    }

    fn predict(&mut self, table: &Table<'_>) -> Result<Output, String> {
        table.validate(&self.config.task)?;
        let (context, query) = table.x.split_at(table.y.len() * table.categorical.len());
        let (fitted, _) = self.fit(&Table {
            x: context,
            query_rows: 0,
            ..*table
        })?;
        self.query(&fitted, query, table.query_rows)
    }
}

enum ColumnCache<'a> {
    Fit(&'a mut Vec<KeyValues>),
    Query(&'a [KeyValues]),
}

struct EmbeddingStage {
    inducing_points: Vec<f32>,
    induce: Block,
    column: Block,
    row: Block,
}

struct CellProjection {
    frequencies: Vec<f32>,
    weights: Vec<f32>,
    bias: Vec<f32>,
}

impl CellProjection {
    fn load(weights: &mut Weights, kind: &str) -> Self {
        let prefix = "row_embedding.cell_embedding";
        Self {
            frequencies: take(weights, &format!("{prefix}.{kind}_freq")),
            weights: take(weights, &format!("{prefix}.{kind}_lin.weight")),
            bias: take(weights, &format!("{prefix}.{kind}_lin.bias")),
        }
    }
}

struct RowEmbedding {
    numeric: CellProjection,
    categorical: CellProjection,
    missing_weight: Vec<f32>,
    target_weight: Vec<f32>,
    readout: Vec<f32>,
    norm: Vec<f32>,
    stages: Vec<EmbeddingStage>,
    width: usize,
    task: Task,
    inducing_count: usize,
}

impl RowEmbedding {
    fn load(weights: &mut Weights, config: &KumoConfig) -> Self {
        let stages = (0..config.embedding_layers)
            .map(|i| {
                let column = format!("row_embedding.col_blocks.{i}");
                EmbeddingStage {
                    inducing_points: take(weights, &format!("{column}.inducing_points")),
                    induce: Block::load(
                        weights,
                        &format!("{column}.inducing_block"),
                        4,
                        Scaling::Logarithmic,
                    ),
                    column: Block::load(
                        weights,
                        &format!("{column}.output_block"),
                        4,
                        Scaling::None,
                    ),
                    row: Block::load(
                        weights,
                        &format!("row_embedding.row_blocks.{i}"),
                        4,
                        Scaling::Gated,
                    ),
                }
            })
            .collect();
        Self {
            numeric: CellProjection::load(weights, "num"),
            categorical: CellProjection::load(weights, "cat"),
            missing_weight: take(weights, "row_embedding.cell_embedding.nan_lin.weight"),
            target_weight: take(
                weights,
                &format!("row_embedding.{}.weight", target_name(&config.task)),
            ),
            readout: take(weights, "row_embedding.readout_token"),
            norm: take(weights, "row_embedding.norm.weight"),
            width: config.cell,
            task: config.task.clone(),
            inducing_count: config.inducing,
            stages,
        }
    }

    fn encode(
        &self,
        values: &[f32],
        labels: &[f32],
        categorical: &[bool],
        means: &[f32],
        mut cache: ColumnCache<'_>,
    ) -> Vec<f32> {
        let columns = categorical.len();
        let rows = values.len() / columns;
        let width = self.width;
        let readout_width = READOUT_TOKENS * width;
        let tokens = columns + READOUT_TOKENS;
        let mut readout = self.readout.repeat(rows);
        let mut cells = self.embed_cells(values, labels, categorical, means);

        for (i, stage) in self.stages.iter().enumerate() {
            let keys = match &mut cache {
                ColumnCache::Fit(keys) => {
                    let input = stage.induce.key_values(cells.clone(), rows);
                    let induced = stage.induce.apply(
                        stage.inducing_points.repeat(columns),
                        self.inducing_count,
                        &input,
                    );
                    keys.push(stage.column.key_values(induced, self.inducing_count));
                    keys.last().expect("column keys just recorded")
                }
                ColumnCache::Query(keys) => &keys[i],
            };
            // Column attention groups tokens by feature. Regroup by row for
            // attention across features and the readout tokens.
            cells = stage.column.apply(cells, rows, keys);
            let mut by_row = Vec::with_capacity(rows * tokens * width);
            for (row, cls) in readout.chunks_exact(readout_width).enumerate() {
                by_row.extend_from_slice(cls);
                for column in 0..columns {
                    let offset = (column * rows + row) * width;
                    by_row.extend_from_slice(&cells[offset..offset + width]);
                }
            }
            if i + 1 == self.stages.len() {
                let row_cache = stage.row.key_values(by_row, tokens);
                readout = stage.row.apply(readout, READOUT_TOKENS, &row_cache);
            } else {
                let row_cache = stage.row.key_values(by_row.clone(), tokens);
                let updated = stage.row.apply(by_row, tokens, &row_cache);
                for (row, values) in updated.chunks_exact(tokens * width).enumerate() {
                    readout[row * readout_width..(row + 1) * readout_width]
                        .copy_from_slice(&values[..readout_width]);
                    for column in 0..columns {
                        let start = (column * rows + row) * width;
                        let source = readout_width + column * width;
                        cells[start..start + width]
                            .copy_from_slice(&values[source..source + width]);
                    }
                }
            }
        }
        rms_norm(&mut readout, &self.norm);
        readout
    }

    fn embed_cells(
        &self,
        values: &[f32],
        labels: &[f32],
        categorical: &[bool],
        means: &[f32],
    ) -> Vec<f32> {
        const FREQUENCIES: usize = 32;
        const FOURIER: usize = 2 * FREQUENCIES;
        const GROUP: usize = 3;
        let cols = categorical.len();
        let rows = values.len() / cols;
        let width = self.width;
        let mut output = Vec::with_capacity(cols * rows * width);
        for col in 0..cols {
            let source_columns = [col, (col + 1) % cols, (col + 3) % cols];
            let projection = source_columns.map(|source| {
                if categorical[source] {
                    &self.categorical
                } else {
                    &self.numeric
                }
            });
            let mut weights = Vec::with_capacity(GROUP * FOURIER * width);
            let mut bias = Vec::with_capacity(width);
            for channel in 0..width {
                for source in projection {
                    weights.extend_from_slice(
                        &source.weights[channel * FOURIER..(channel + 1) * FOURIER],
                    );
                }
                bias.push(
                    projection
                        .iter()
                        .map(|source| source.bias[channel])
                        .sum::<f32>(),
                );
            }
            let mut fourier_values = vec![0.0; rows * GROUP * FOURIER];
            for (row, dest) in values
                .chunks_exact(cols)
                .zip(fourier_values.as_chunks_mut::<{ GROUP * FOURIER }>().0)
            {
                for (group, &source) in source_columns.iter().enumerate() {
                    let x = if row[source].is_nan() {
                        means[source]
                    } else {
                        row[source]
                    };
                    let frequency = &projection[group].frequencies
                        [group * FREQUENCIES..(group + 1) * FREQUENCIES];
                    let (sines, cosines) =
                        dest[group * FOURIER..(group + 1) * FOURIER].split_at_mut(FREQUENCIES);
                    fourier(x, frequency, sines, cosines);
                }
            }
            let mut column = multiply(
                Matrix::packed(&fourier_values, GROUP * FOURIER),
                Matrix::packed(&weights, GROUP * FOURIER).transpose(),
            );
            for (i, (row, cells)) in values
                .chunks_exact(cols)
                .zip(column.chunks_exact_mut(width))
                .enumerate()
            {
                let missing = source_columns.map(|source| row[source].is_nan());
                for (channel, cell) in cells.iter_mut().enumerate() {
                    let correction = missing
                        .iter()
                        .zip(&self.missing_weight[channel * GROUP..(channel + 1) * GROUP])
                        .filter_map(|(&missing, &weight)| missing.then_some(weight))
                        .sum::<f32>();
                    *cell = (*cell + bias[channel]) + correction;
                    if let Some(&label) = labels.get(i) {
                        match &self.task {
                            Task::Regression => *cell += label * self.target_weight[channel],
                            Task::Classification => {
                                let class = label as usize;
                                *cell += self.target_weight[class * width + channel];
                            }
                        }
                    }
                }
            }
            output.extend(column);
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the NVIDIA small regression checkpoint and CPU reference fixture"]
    fn agrees_with_nvidia_reference() {
        let checkpoint = std::env::var_os("ONCEOVER_KUMO_MODEL").unwrap();
        let reference = std::env::var_os("ONCEOVER_KUMO_ORACLE").unwrap();
        let data = std::fs::read_to_string(reference).unwrap();
        let mut parts = data.lines().map(|line| {
            line.split_ascii_whitespace()
                .map(|value| value.parse::<f32>().unwrap())
                .collect::<Vec<_>>()
        });
        let x = parts.next().unwrap();
        let y = parts.next().unwrap();
        let expected = parts.next().unwrap();
        let categorical = [false, true, false];
        let query_rows = x.len() / categorical.len() - y.len();
        let mut model = CpuKumo::load(Path::new(&checkpoint)).unwrap();
        let table = Table {
            x: &x,
            y: &y,
            categorical: &categorical,
            query_rows,
        };
        let actual = model.predict(&table).unwrap().values;
        assert_eq!(actual.len(), expected.len());
        let mut max_error = 0.0f32;
        for (i, (&observed, &reference)) in actual.iter().zip(&expected).enumerate() {
            let error = (observed - reference).abs();
            max_error = max_error.max(error);
            assert!(
                error <= 0.0001 + 0.00001 * reference.abs(),
                "quantile {i}: {observed} versus {reference}"
            );
        }
        println!(
            "{} quantiles, maximum absolute difference {max_error}",
            actual.len()
        );

        let (context, queries) = x.split_at(y.len() * categorical.len());
        let (fitted, _) = model
            .fit(&Table {
                x: context,
                query_rows: 0,
                ..table
            })
            .unwrap();
        let first = model
            .query(&fitted, &queries[..categorical.len()], 1)
            .unwrap();
        for (observed, reference) in first.values.iter().zip(&actual) {
            assert!(
                (observed - reference).abs() < 0.0001,
                "query isolation changed a prediction"
            );
        }

        let repeats = 128;
        let repeated_queries = queries.repeat(repeats);
        let repeated = model
            .query(&fitted, &repeated_queries, query_rows * repeats)
            .unwrap();
        assert_eq!(repeated.values.len(), actual.len() * repeats);
        for (observed, reference) in repeated.values.iter().zip(actual.iter().cycle()) {
            assert!(
                (observed - reference).abs() < 0.0001,
                "parallel query batches changed the result or row order"
            );
        }
    }
}
