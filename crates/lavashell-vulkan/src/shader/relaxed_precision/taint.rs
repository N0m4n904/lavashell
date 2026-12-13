// SPDX-License-Identifier: GPL-3.0-only
use super::index::{FieldKey, FieldSource, ModuleIndex};
use super::types::{first_id, is_float_comparison, is_image_sample_or_fetch, phi_values};
use rspirv::dr::{Instruction, Module, Operand};
use rspirv::spirv::{GlslStd450Op, Op, Word};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct TaintState {
    pub(super) ids: BTreeSet<Word>,
    pub(super) fields: BTreeSet<FieldKey>,
}

fn is_coordinate_glsl_op(op: GlslStd450Op) -> bool {
    matches!(
        op,
        GlslStd450Op::Floor
            | GlslStd450Op::Ceil
            | GlslStd450Op::Trunc
            | GlslStd450Op::Round
            | GlslStd450Op::RoundEven
            | GlslStd450Op::Fract
            | GlslStd450Op::Length
            | GlslStd450Op::Distance
            | GlslStd450Op::Normalize
            | GlslStd450Op::Sin
            | GlslStd450Op::Cos
            | GlslStd450Op::Tan
            | GlslStd450Op::Asin
            | GlslStd450Op::Acos
            | GlslStd450Op::Atan
            | GlslStd450Op::Atan2
    )
}

impl TaintState {
    fn seed_id(&mut self, index: &ModuleIndex<'_>, id: Word) {
        if !index.is_const(id) {
            self.ids.extend([id]);
        }
    }

    fn mark_id(&mut self, index: &ModuleIndex<'_>, id: Word) -> bool {
        !index.is_const(id) && self.ids.insert(id)
    }

    fn mark_field(&mut self, index: &ModuleIndex<'_>, struct_id: Word, field: u32) -> bool {
        !index.is_const(struct_id) && self.fields.insert((struct_id, field))
    }

    fn mark_source(&mut self, index: &ModuleIndex<'_>, source: FieldSource) -> bool {
        match source {
            FieldSource::Id(id) => self.mark_id(index, id),
            FieldSource::Field((struct_id, field)) => self.mark_field(index, struct_id, field),
        }
    }

    fn mark_operands(&mut self, index: &ModuleIndex<'_>, operands: &[Operand]) -> bool {
        let mut changed = false;
        for operand in operands {
            if let Some(id) = operand.id_ref_any() {
                changed |= self.mark_id(index, id);
            }
        }
        changed
    }

    fn propagate_taint_backward(&mut self, index: &ModuleIndex<'_>) {
        let mut changed = true;
        while changed {
            changed = false;

            let ids: Vec<Word> = self.ids.iter().copied().collect();
            for id in ids {
                if let Some(local) = index.local_vars.get(&id) {
                    if let Some(init) = local.initializer {
                        changed |= self.mark_id(index, init);
                    }
                    for &stored in &local.stores {
                        changed |= self.mark_id(index, stored);
                    }
                }
                let Some(&instruction) = index.definitions.get(&id) else {
                    continue;
                };
                changed |= self.step_taint_instruction(index, id, instruction);
            }

            changed |= self.step_fields_backward(index);
        }
    }

    fn step_fields_backward(&mut self, index: &ModuleIndex<'_>) -> bool {
        let mut changed = false;
        let fields: Vec<FieldKey> = self.fields.iter().copied().collect();
        for (struct_id, field) in fields {
            let Some(sources) = index.field_sources(struct_id, field) else {
                continue;
            };
            for source in sources {
                changed |= self.mark_source(index, source);
            }
        }
        changed
    }

    fn step_taint_instruction(
        &mut self,
        index: &ModuleIndex<'_>,
        id: Word,
        instruction: &Instruction,
    ) -> bool {
        let opcode = instruction.class.opcode;
        if is_image_sample_or_fetch(opcode) {
            return self.mark_operands(index, instruction.operands.get(1..).unwrap_or_default());
        }
        match opcode {
            Op::FunctionParameter => {
                let mut changed = false;
                for &arg in index.call_arguments_for_param(id) {
                    changed |= self.mark_id(index, arg);
                }
                changed
            }
            Op::FunctionCall => {
                let Some(returns) = first_id(&instruction.operands)
                    .and_then(|callee| index.function_returns.get(&callee))
                else {
                    return false;
                };
                let mut changed = false;
                for &returned in returns {
                    changed |= self.mark_id(index, returned);
                }
                changed
            }
            Op::CompositeExtract => index
                .extract_source(instruction)
                .is_some_and(|source| self.mark_source(index, source)),
            Op::Select => {
                self.mark_operands(index, instruction.operands.get(1..3).unwrap_or_default())
            }
            Op::Phi => {
                let mut changed = false;
                for incoming in phi_values(&instruction.operands) {
                    changed |= self.mark_id(index, incoming);
                }
                changed
            }
            Op::ExtInst => {
                self.mark_operands(index, instruction.operands.get(2..).unwrap_or_default())
            }
            _ => self.mark_operands(index, &instruction.operands),
        }
    }

    fn propagate_color_flow_backward(&mut self, index: &ModuleIndex<'_>) {
        let mut changed = true;
        while changed {
            changed = false;
            let ids: Vec<Word> = self.ids.iter().copied().collect();
            for id in ids {
                let Some(sources) = index.color_sources(id) else {
                    continue;
                };
                for source in sources {
                    changed |= self.mark_source(index, source);
                }
            }
            changed |= self.step_fields_backward(index);
        }
    }
}

pub(super) fn compute_taint(
    module: &Module,
    index: &ModuleIndex<'_>,
    include_comparisons: bool,
) -> TaintState {
    let mut taint = TaintState::default();
    for function in &module.functions {
        for block in &function.blocks {
            for instruction in &block.instructions {
                let opcode = instruction.class.opcode;
                if is_image_sample_or_fetch(opcode) {
                    for operand in instruction.operands.iter().skip(1) {
                        if let Some(id) = operand.id_ref_any() {
                            taint.seed_id(index, id);
                        }
                    }
                } else if matches!(opcode, Op::ConvertFToS | Op::ConvertFToU | Op::Bitcast)
                    || (include_comparisons && is_float_comparison(opcode))
                {
                    for operand in &instruction.operands {
                        if let Some(id) = operand.id_ref_any() {
                            taint.seed_id(index, id);
                        }
                    }
                } else if opcode == Op::ExtInst
                    && index
                        .types
                        .glsl_op(instruction)
                        .is_some_and(is_coordinate_glsl_op)
                {
                    for operand in instruction.operands.iter().skip(2) {
                        if let Some(id) = operand.id_ref_any() {
                            taint.seed_id(index, id);
                        }
                    }
                }
            }
        }
    }
    taint.propagate_taint_backward(index);
    taint
}

pub(super) fn compute_reaches_color_output(index: &ModuleIndex<'_>) -> TaintState {
    let mut reaches = TaintState::default();
    for &stored in &index.output_stores {
        reaches.seed_id(index, stored);
    }
    reaches.propagate_color_flow_backward(index);
    reaches
}

pub(super) fn pure_color_inputs(
    index: &ModuleIndex<'_>,
    comparison_taint: &TaintState,
    reaches_output: &TaintState,
) -> BTreeSet<Word> {
    index
        .candidate_inputs
        .iter()
        .copied()
        .filter(|id| !comparison_taint.ids.contains(id) && reaches_output.ids.contains(id))
        .collect()
}
