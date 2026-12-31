use rand::{RngExt, SeedableRng, rngs::StdRng};

use crate::ai::BotView;

use super::Evaluator;
use super::inputs::{INPUTS, inputs};

/// A win chance from a neural network: the 903 [`inputs`], then hidden layers with ReLU,
/// then one number squeezed between 0 and 1 by a sigmoid.
///
/// Written by hand, so the server needs no ML library to run one. Only the non-zero inputs
/// are added up in the first layer, which is most of the work.
#[derive(Debug, Clone, PartialEq)]
pub struct Network {
    /// The hidden layers, then the output layer of size 1.
    pub layers: Vec<Layer>,
}

/// One layer: every input times its weight to every output, plus each output's bias.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub inputs: usize,
    pub outputs: usize,
    /// `inputs × outputs`, input by input: input `i`'s weights are `weights[i * outputs..][..outputs]`.
    pub weights: Vec<f32>,
    pub bias: Vec<f32>,
}

impl Layer {
    fn zero(inputs: usize, outputs: usize) -> Self {
        Self { inputs, outputs, weights: vec![0.0; inputs * outputs], bias: vec![0.0; outputs] }
    }

    fn weights_of(&self, input: usize) -> &[f32] {
        &self.weights[input * self.outputs..][..self.outputs]
    }
}

/// The values every layer gave for one position, kept for learning.
struct Pass {
    /// After ReLU, one list per hidden layer.
    hidden: Vec<Vec<f32>>,
    chance: f32,
}

impl Network {
    /// A new network with these hidden layer sizes, such as `[64, 32]`. Its weights are random,
    /// picked by `seed`, at the size that keeps each layer's values from growing or shrinking.
    pub fn new(hidden: &[usize], seed: u64) -> Self {
        let mut rng = StdRng::seed_from_u64(seed);
        let sizes: Vec<usize> = [INPUTS].into_iter().chain(hidden.iter().copied()).chain([1]).collect();
        let layers = sizes
            .windows(2)
            .map(|pair| {
                let mut layer = Layer::zero(pair[0], pair[1]);
                // He initialization, from a uniform distribution
                let reach = (6.0 / pair[0] as f32).sqrt();
                layer.weights.iter_mut().for_each(|w| *w = reach * (2.0 * rng.random::<f32>() - 1.0));
                layer
            })
            .collect();
        Self { layers }
    }

    /// A bigger network with these hidden layer sizes that gives the same win chances as this
    /// one, so training it goes on from what this one learned, with room to learn more.
    ///
    /// Each old layer may get wider: its new neurons get random weights in, picked by `seed`,
    /// and weights of 0 out, so they change nothing until training gives them a use. Layers
    /// may be added after the old ones, each at least as big as the one before it: they pass
    /// the old values through unchanged, which ReLU keeps exact, as its values are never
    /// below 0. Fewer or smaller layers would lose what it learned, so they are refused.
    pub fn grown(&self, hidden: &[usize], seed: u64) -> Result<Self, String> {
        let old = self.hidden();
        let wider = hidden.len() >= old.len() && old.iter().zip(hidden).all(|(was, now)| now >= was);
        let added = &hidden[old.len().min(hidden.len())..];
        let mut before = match old.len().checked_sub(1) {
            Some(last) if wider => hidden[last],
            _ => INPUTS,
        };
        let deeper = wider
            && added.iter().all(|&size| {
                let fits = size >= before;
                before = size;
                fits
            });
        if !deeper {
            return Err(format!(
                "{old:?} can't grow into {hidden:?}: keep every layer and make each one the same size or bigger, and add layers only after them, each at least as big as the one before"
            ));
        }
        let mut grown = Self::new(hidden, seed);
        // How many of the previous layer's values are the old network's
        let mut real = INPUTS;
        let mut olds = self.layers[..old.len()].iter();
        let count = grown.layers.len();
        for (index, layer) in grown.layers.iter_mut().enumerate() {
            let was = if index + 1 == count { self.layers.last() } else { olds.next() };
            let outputs = layer.outputs;
            match was {
                // An old layer, maybe wider: its old weights, and nothing in from new neurons
                Some(was) => {
                    for input in 0..layer.inputs {
                        for output in 0..was.outputs {
                            layer.weights[input * outputs + output] =
                                if input < real { was.weights[input * was.outputs + output] } else { 0.0 };
                        }
                    }
                    layer.bias[..was.outputs].copy_from_slice(&was.bias);
                    real = was.outputs;
                }
                // An added layer: passes the old values through
                None => {
                    for input in 0..layer.inputs {
                        for output in 0..real {
                            layer.weights[input * outputs + output] = if input == output { 1.0 } else { 0.0 };
                        }
                    }
                }
            }
        }
        Ok(grown)
    }

    /// The same shape, every weight 0: for adding up changes.
    pub fn zero_like(&self) -> Self {
        Self { layers: self.layers.iter().map(|layer| Layer::zero(layer.inputs, layer.outputs)).collect() }
    }

    /// The hidden layer sizes, such as `[64, 32]`.
    pub fn hidden(&self) -> Vec<usize> {
        self.layers[..self.layers.len() - 1].iter().map(|layer| layer.outputs).collect()
    }

    /// The win chance for these non-zero inputs, from [`inputs`].
    pub fn win_chance(&self, active: &[(u16, f32)]) -> f32 {
        self.pass(active).chance
    }

    fn pass(&self, active: &[(u16, f32)]) -> Pass {
        let (first, rest) = self.layers.split_first().expect("a network has layers");
        let mut values = first.bias.clone();
        for &(input, x) in active {
            for (value, weight) in values.iter_mut().zip(first.weights_of(input.into())) {
                *value += x * weight;
            }
        }
        let mut hidden = Vec::with_capacity(rest.len());
        for layer in rest {
            values.iter_mut().for_each(|value| *value = value.max(0.0));
            let mut next = layer.bias.clone();
            for (input, &x) in values.iter().enumerate() {
                if x != 0.0 {
                    for (value, weight) in next.iter_mut().zip(layer.weights_of(input)) {
                        *value += x * weight;
                    }
                }
            }
            hidden.push(values);
            values = next;
        }
        Pass { hidden, chance: sigmoid(values[0]) }
    }

    /// Adds to `sums` how this position wants the weights to move, times `error`: what the
    /// chance should have been minus what it was. That is the gradient of the log loss,
    /// found by backpropagation.
    pub fn add_gradient(&self, sums: &mut Self, active: &[(u16, f32)], error: f32) {
        let pass = self.pass(active);
        let mut delta = vec![error];
        for index in (0..self.layers.len()).rev() {
            let (layer, sum) = (&self.layers[index], &mut sums.layers[index]);
            for (bias, d) in sum.bias.iter_mut().zip(&delta) {
                *bias += d;
            }
            if index == 0 {
                for &(input, x) in active {
                    let input = usize::from(input);
                    for (weight, d) in sum.weights[input * layer.outputs..][..layer.outputs].iter_mut().zip(&delta) {
                        *weight += x * d;
                    }
                }
                break;
            }
            let below = &pass.hidden[index - 1];
            let mut next = vec![0.0; layer.inputs];
            for (input, &x) in below.iter().enumerate() {
                // ReLU passes nothing back where it gave 0
                if x == 0.0 {
                    continue;
                }
                let weights = layer.weights_of(input);
                let sum_weights = &mut sum.weights[input * layer.outputs..][..layer.outputs];
                for ((weight_sum, weight), d) in sum_weights.iter_mut().zip(weights).zip(&delta) {
                    *weight_sum += x * d;
                    next[input] += weight * d;
                }
            }
            delta = next;
        }
    }

    /// Adds `other`, of the same shape, times `scale`.
    pub fn add_scaled(&mut self, other: &Self, scale: f32) {
        for (layer, more) in self.layers.iter_mut().zip(&other.layers) {
            for (w, m) in layer.weights.iter_mut().zip(&more.weights).chain(layer.bias.iter_mut().zip(&more.bias)) {
                *w += scale * m;
            }
        }
    }

    pub fn is_finite(&self) -> bool {
        self.numbers().all(|w| w.is_finite())
    }

    /// Every weight and bias, layer by layer: a layer's weights, then its biases.
    pub fn numbers(&self) -> impl Iterator<Item = &f32> {
        self.layers.iter().flat_map(|layer| layer.weights.iter().chain(&layer.bias))
    }

    /// [`Self::numbers`], to change them.
    pub fn numbers_mut(&mut self) -> impl Iterator<Item = &mut f32> {
        self.layers.iter_mut().flat_map(|layer| layer.weights.iter_mut().chain(layer.bias.iter_mut()))
    }
}

impl Evaluator for Network {
    fn score(&self, view: &BotView, still_mine: bool) -> f32 {
        self.win_chance(&inputs(view, still_mine))
    }
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}
