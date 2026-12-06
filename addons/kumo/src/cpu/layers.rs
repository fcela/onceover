//! Transformer blocks for the Kumo small regressor. The graph follows NVIDIA
//! SDM and Paddock's native backend (see licenses/Kumo-NOTICE.md).

use std::collections::HashMap;
use std::ops::Range;

#[cfg(not(target_os = "macos"))]
use rayon::prelude::*;

use super::math::{Matrix, apply_tanh_gate, dot, gelu, inv_rms, multiply, rms_norm, softmax};

pub(crate) type Weights = HashMap<String, Vec<f32>>;

pub(crate) fn take(weights: &mut Weights, name: &str) -> Vec<f32> {
    weights.remove(name).expect("validated Kumo tensor schema")
}

pub(crate) struct Linear {
    weights: Vec<f32>,
    bias: Vec<f32>,
    width: usize,
}

impl Linear {
    pub(crate) fn load(weights: &mut Weights, name: &str) -> Self {
        let values = take(weights, &format!("{name}.weight"));
        let bias = take(weights, &format!("{name}.bias"));
        let width = values.len() / bias.len();
        Self {
            weights: values,
            bias,
            width,
        }
    }

    pub(crate) fn load_checked(weights: &mut Weights, name: &str) -> Result<Self, String> {
        let values = weights
            .remove(&format!("{name}.weight"))
            .ok_or_else(|| format!("missing tensor {name}.weight"))?;
        let bias = weights
            .remove(&format!("{name}.bias"))
            .ok_or_else(|| format!("missing tensor {name}.bias"))?;
        if bias.is_empty() || !values.len().is_multiple_of(bias.len()) {
            return Err(format!("invalid linear layer dimensions for {name}"));
        }
        let width = values.len() / bias.len();
        Ok(Self {
            weights: values,
            bias,
            width,
        })
    }

    pub(crate) fn output_dim(&self) -> usize {
        self.bias.len()
    }

    pub(crate) fn apply(&self, input: &[f32]) -> Vec<f32> {
        self.project(input, 0..self.bias.len())
    }

    fn project(&self, input: &[f32], outputs: Range<usize>) -> Vec<f32> {
        let mut result = multiply(
            Matrix::packed(input, self.width),
            Matrix::packed(
                &self.weights[outputs.start * self.width..outputs.end * self.width],
                self.width,
            )
            .transpose(),
        );
        for row in result.chunks_exact_mut(outputs.len()) {
            for (value, &bias) in row.iter_mut().zip(&self.bias[outputs.clone()]) {
                *value += bias;
            }
        }
        result
    }
}

pub(crate) struct KeyValues {
    projected: Vec<f32>,
    length: usize,
}

pub(crate) enum Scaling {
    None,
    Logarithmic,
    Gated,
}

struct RotaryGate {
    query_freq: Vec<f32>,
    key_freq: Vec<f32>,
    input: Linear,
    output: Linear,
}

pub(crate) struct Block {
    width: usize,
    heads: usize,
    query_norm: Vec<f32>,
    key_value_norm: Vec<f32>,
    feed_norm: Vec<f32>,
    qkv: Linear,
    attention_out: Linear,
    feed_in: Linear,
    feed_out: Linear,
    scales: Option<Vec<f32>>,
    gate: Option<RotaryGate>,
}

impl Block {
    pub(crate) fn load(weights: &mut Weights, name: &str, heads: usize, scaling: Scaling) -> Self {
        let query_norm = take(weights, &format!("{name}.query_norm.weight"));
        let scales = match scaling {
            Scaling::None => None,
            _ => Some(take(
                weights,
                &format!("{name}.attn.sdpa.query_scaling.head_scale"),
            )),
        };
        let gate = match scaling {
            Scaling::Gated => Some(RotaryGate {
                query_freq: take(weights, &format!("{name}.attn.query_transform.0.inv_freq")),
                key_freq: take(weights, &format!("{name}.attn.key_transform.0.inv_freq")),
                input: Linear::load(weights, &format!("{name}.attn.sdpa.query_scaling.gate.0")),
                output: Linear::load(weights, &format!("{name}.attn.sdpa.query_scaling.gate.2")),
            }),
            _ => None,
        };
        Self {
            width: query_norm.len(),
            heads,
            query_norm,
            scales,
            gate,
            key_value_norm: take(weights, &format!("{name}.key_value_norm.weight")),
            feed_norm: take(weights, &format!("{name}.mlp.0.weight")),
            qkv: Linear::load(weights, &format!("{name}.attn.qkv_lin")),
            attention_out: Linear::load(weights, &format!("{name}.attn.out_lin")),
            feed_in: Linear::load(weights, &format!("{name}.mlp.1")),
            feed_out: Linear::load(weights, &format!("{name}.mlp.3")),
        }
    }

    pub(crate) fn key_values(&self, mut input: Vec<f32>, length: usize) -> KeyValues {
        rms_norm(&mut input, &self.key_value_norm);
        let d = self.width;
        let mut projected = self.qkv.project(&input, d..3 * d);
        self.transform_heads(
            &mut projected,
            length,
            2 * d,
            self.gate.as_ref().map(|gate| gate.key_freq.as_slice()),
        );
        KeyValues { projected, length }
    }

    pub(crate) fn apply(&self, mut input: Vec<f32>, length: usize, cache: &KeyValues) -> Vec<f32> {
        #[cfg(not(target_os = "macos"))]
        if super::math::parallel_gemm_enabled() {
            let workers = rayon::current_num_threads();
            let groups = input.len() / (length * self.width);
            // Independent groups can share the fit's workers without
            // giving each small matrix multiply its own Rayon tasks.
            if groups > 1 && groups * length >= 256 && workers > 1 {
                let groups_per_tile = groups.div_ceil(workers);
                input
                    .par_chunks_mut(groups_per_tile * length * self.width)
                    .zip(
                        cache
                            .projected
                            .par_chunks(groups_per_tile * cache.length * self.width * 2),
                    )
                    .for_each(|(tile, projected)| {
                        super::math::with_parallel_gemm(false, || {
                            self.update(tile, length, projected, cache.length)
                        });
                    });
                return input;
            }
            // All rows in a single context group can attend independently
            // once its keys and values are ready. Rotary positions require
            // the original sequence offsets, so keep gated groups intact.
            if groups == 1 && self.gate.is_none() && length >= 256 && workers > 1 {
                input
                    .par_chunks_mut(length.div_ceil(workers) * self.width)
                    .for_each(|tile| {
                        super::math::with_parallel_gemm(false, || {
                            self.update(
                                tile,
                                tile.len() / self.width,
                                &cache.projected,
                                cache.length,
                            )
                        });
                    });
                return input;
            }
        }
        self.update(&mut input, length, &cache.projected, cache.length);
        input
    }

    fn update(&self, input: &mut [f32], length: usize, projected: &[f32], cache_length: usize) {
        let mut queries = input.to_vec();
        rms_norm(&mut queries, &self.query_norm);
        let mut queries = self.qkv.project(&queries, 0..self.width);
        self.transform_heads(
            &mut queries,
            length,
            self.width,
            self.gate.as_ref().map(|gate| gate.query_freq.as_slice()),
        );
        if let Some(scales) = &self.scales {
            let gate = self.gate.as_ref().map(|gate| {
                let mut hidden = gate.input.apply(&queries);
                gelu(&mut hidden);
                gate.output.apply(&hidden)
            });
            let log_length = (cache_length as f32).ln();
            let head_width = self.width / self.heads;
            for row in queries.chunks_exact_mut(self.width) {
                for (head_index, head) in row.chunks_exact_mut(head_width).enumerate() {
                    let scale = log_length * scales[head_index];
                    for value in head.iter_mut() {
                        *value *= scale;
                    }
                }
            }
            if let Some(gate) = &gate {
                apply_tanh_gate(&mut queries, gate);
            }
        }
        let attention = self.attend(&queries, length, projected, cache_length);
        for (value, update) in input.iter_mut().zip(self.attention_out.apply(&attention)) {
            *value += update;
        }

        let mut feed = input.to_vec();
        rms_norm(&mut feed, &self.feed_norm);
        let mut hidden = self.feed_in.apply(&feed);
        gelu(&mut hidden);
        for (value, update) in input.iter_mut().zip(self.feed_out.apply(&hidden)) {
            *value += update;
        }
    }

    fn transform_heads(
        &self,
        values: &mut [f32],
        length: usize,
        row_stride: usize,
        frequencies: Option<&[f32]>,
    ) {
        let head_width = self.width / self.heads;
        let rotations = frequencies.map(|frequency| {
            (0..length)
                .flat_map(|position| {
                    frequency
                        .iter()
                        .map(move |value| (position as f32 * value).sin_cos())
                })
                .collect::<Vec<_>>()
        });
        let heads = values
            .chunks_exact_mut(row_stride)
            .flat_map(|row| row[..self.width].chunks_exact_mut(head_width));
        for (i, head) in heads.enumerate() {
            if let Some(rotations) = &rotations {
                let half = head_width / 2;
                let position = (i / self.heads) % length;
                let (left, right) = head.split_at_mut(head_width / 2);
                for ((a, b), &(sin, cos)) in left
                    .iter_mut()
                    .zip(right)
                    .zip(&rotations[position * half..(position + 1) * half])
                {
                    (*a, *b) = (*a * cos - *b * sin, *b * cos + *a * sin);
                }
            }
            let inv = inv_rms(head, 1e-6);
            for value in head {
                *value *= inv;
            }
        }
    }

    fn attend(
        &self,
        queries: &[f32],
        length: usize,
        projected: &[f32],
        cache_length: usize,
    ) -> Vec<f32> {
        const QUERY_TILE: usize = 128;
        // On Linux ARM64, GEMM overtakes direct attention sooner on wide
        // rows. The narrower groups still benefit from the direct kernel.
        const DIRECT_ATTENTION_LIMIT: usize =
            if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
                32
            } else {
                64
            };
        let d = self.width;
        let head_width = d / self.heads;
        let scale = (head_width as f32).sqrt().recip();
        let mut output = vec![0.0; queries.len()];
        let cache_stride = 2 * d;
        let groups = queries
            .chunks_exact(length * d)
            .zip(projected.chunks_exact(cache_length * cache_stride))
            .zip(output.chunks_exact_mut(length * d));
        for ((query, key_values), output) in groups {
            for offset in (0..d).step_by(head_width) {
                const SMALL_ATTENTION_KEYS: usize = 64;
                if cache_length <= DIRECT_ATTENTION_LIMIT {
                    let range = offset..offset + head_width;
                    let value_range = d + offset..d + offset + head_width;
                    let rows = key_values.chunks_exact(cache_stride);
                    let mut scores = [0.0; SMALL_ATTENTION_KEYS];
                    let scores = &mut scores[..cache_length];
                    for (input, output) in query.chunks_exact(d).zip(output.chunks_exact_mut(d)) {
                        for (score, row) in scores.iter_mut().zip(rows.clone()) {
                            *score = dot(&input[range.clone()], &row[range.clone()]);
                        }
                        softmax(scores, scale);
                        let head = &mut output[range.clone()];
                        for (&weight, row) in scores.iter().zip(rows.clone()) {
                            for (cell, &feature) in head.iter_mut().zip(&row[value_range.clone()]) {
                                *cell += weight * feature;
                            }
                        }
                    }
                    continue;
                }
                let keys = Matrix::strided(
                    &key_values[offset..],
                    cache_length,
                    head_width,
                    cache_stride,
                )
                .transpose();
                let values = Matrix::strided(
                    &key_values[d + offset..],
                    cache_length,
                    head_width,
                    cache_stride,
                );
                for start in (0..length).step_by(QUERY_TILE) {
                    let rows = QUERY_TILE.min(length - start);
                    let query = Matrix::strided(&query[start * d + offset..], rows, head_width, d);
                    let mut scores = multiply(query, keys);
                    for row in scores.chunks_exact_mut(cache_length) {
                        softmax(row, scale);
                    }
                    let attended = multiply(Matrix::packed(&scores, cache_length), values);
                    let dest = &mut output[start * d..(start + rows) * d];
                    for (head, row) in attended
                        .chunks_exact(head_width)
                        .zip(dest.chunks_exact_mut(d))
                    {
                        row[offset..offset + head_width].copy_from_slice(head);
                    }
                }
            }
        }
        output
    }
}
