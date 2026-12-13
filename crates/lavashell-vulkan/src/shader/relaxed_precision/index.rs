// SPDX-License-Identifier: GPL-3.0-only
use super::types::{TypeInfo, first_id, id_at, is_safe_color_glsl_op, literal_u32_at, phi_values};
use rspirv::dr::{Function, Instruction, Module, Operand};
use rspirv::spirv::{Decoration, GlslStd450Op, Op, StorageClass, Word};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type FieldKey = (Word, u32);

pub(super) struct LocalVarInfo {
    pub(super) pointee: Word,
    pub(super) initializer: Option<Word>,
    pub(super) stores: Vec<Word>,
    pub(super) escaped: bool,
}

#[derive(Default)]
struct BuildScratch<'module> {
    function_params: BTreeMap<Word, Vec<Word>>,
    calls: Vec<&'module Instruction>,
    access_chain_base: BTreeMap<Word, Word>,
}

pub(super) struct ModuleIndex<'module> {
    pub(super) types: TypeInfo,
    pub(super) definitions: BTreeMap<Word, &'module Instruction>,
    pub(super) function_returns: BTreeMap<Word, Vec<Word>>,
    param_args: BTreeMap<Word, Vec<Word>>,
    pub(super) color_outputs: BTreeSet<Word>,
    pub(super) candidate_inputs: BTreeSet<Word>,
    pub(super) local_vars: BTreeMap<Word, LocalVarInfo>,
    pub(super) output_stores: Vec<Word>,
    pub(super) existing_relaxed: BTreeSet<Word>,
}

#[derive(Clone, Copy)]
pub(super) enum FieldSource {
    Id(Word),
    Field(FieldKey),
}

fn collect_annotations(module: &Module) -> (BTreeSet<Word>, BTreeSet<Word>, BTreeSet<Word>) {
    let mut existing_relaxed = BTreeSet::new();
    let mut builtins = BTreeSet::new();
    let mut locations = BTreeSet::new();
    for annotation in &module.annotations {
        if annotation.class.opcode != Op::Decorate {
            continue;
        }
        let [Operand::IdRef(target), Operand::Decoration(decoration), ..] =
            annotation.operands.as_slice()
        else {
            continue;
        };
        match decoration {
            Decoration::RelaxedPrecision => existing_relaxed.extend([*target]),
            Decoration::BuiltIn => builtins.extend([*target]),
            Decoration::Location => locations.extend([*target]),
            _ => {}
        }
    }
    (existing_relaxed, builtins, locations)
}

impl<'module> ModuleIndex<'module> {
    pub(super) fn build(module: &'module Module, types: TypeInfo) -> Self {
        let (existing_relaxed, builtins, locations) = collect_annotations(module);
        let mut color_outputs = BTreeSet::new();
        let mut candidate_inputs = BTreeSet::new();
        for instruction in &module.types_global_values {
            if instruction.class.opcode != Op::Variable {
                continue;
            }
            let (Some(id), Some(ptr_ty)) = (instruction.result_id, instruction.result_type) else {
                continue;
            };
            let Some(&(storage_class, pointee)) = types.pointers.get(&ptr_ty) else {
                continue;
            };
            if !locations.contains(&id) || builtins.contains(&id) || !types.is_vec4(pointee) {
                continue;
            }
            match storage_class {
                StorageClass::Output => color_outputs.extend([id]),
                StorageClass::Input => candidate_inputs.extend([id]),
                _ => {}
            }
        }

        let mut index = Self {
            types,
            definitions: BTreeMap::new(),
            function_returns: BTreeMap::new(),
            param_args: BTreeMap::new(),
            color_outputs,
            candidate_inputs,
            local_vars: BTreeMap::new(),
            output_stores: Vec::new(),
            existing_relaxed,
        };
        let mut scratch = BuildScratch::default();
        for function in &module.functions {
            index.index_function(function, &mut scratch);
        }
        index.index_param_args(&scratch);
        index.index_stores_and_escapes(module, &scratch.access_chain_base);
        index
    }

    fn index_function(&mut self, function: &'module Function, scratch: &mut BuildScratch<'module>) {
        let mut params = Vec::new();
        for param in &function.parameters {
            if let Some(id) = param.result_id {
                params.push(id);
                self.definitions.extend([(id, param)]);
            }
        }

        let mut returns = Vec::new();
        for block in &function.blocks {
            for instruction in &block.instructions {
                if let Some(id) = instruction.result_id {
                    self.definitions.extend([(id, instruction)]);
                }
                match instruction.class.opcode {
                    Op::Variable => {
                        if let (Some(id), Some(ptr_ty)) =
                            (instruction.result_id, instruction.result_type)
                            && let Some(&(StorageClass::Function, pointee)) =
                                self.types.pointers.get(&ptr_ty)
                        {
                            let initializer = id_at(&instruction.operands, 1);
                            self.local_vars.extend([(
                                id,
                                LocalVarInfo {
                                    pointee,
                                    initializer,
                                    stores: Vec::new(),
                                    escaped: false,
                                },
                            )]);
                        }
                    }
                    Op::AccessChain | Op::InBoundsAccessChain | Op::PtrAccessChain => {
                        if let (Some(id), Some(base)) =
                            (instruction.result_id, first_id(&instruction.operands))
                        {
                            scratch.access_chain_base.extend([(id, base)]);
                        }
                    }
                    Op::FunctionCall => {
                        scratch.calls.push(instruction);
                    }
                    Op::ReturnValue => {
                        if let Some(value) = first_id(&instruction.operands) {
                            returns.push(value);
                        }
                    }
                    _ => {}
                }
            }
        }

        if let Some(func_id) = function.def.as_ref().and_then(|def| def.result_id) {
            scratch.function_params.extend([(func_id, params)]);
            self.function_returns.extend([(func_id, returns)]);
        }
    }

    fn index_param_args(&mut self, scratch: &BuildScratch<'module>) {
        for call in &scratch.calls {
            let Some(callee) = first_id(&call.operands) else {
                continue;
            };
            let Some(params) = scratch.function_params.get(&callee) else {
                continue;
            };
            for (&param_id, arg) in params
                .iter()
                .zip(call.operands.iter().skip(1).filter_map(Operand::id_ref_any))
            {
                self.param_args.entry(param_id).or_default().push(arg);
            }
        }
    }

    fn root_local_var(
        &self,
        access_chain_base: &BTreeMap<Word, Word>,
        mut pointer: Word,
    ) -> Option<Word> {
        let mut remaining = access_chain_base.len() + 1;
        while remaining > 0 {
            if self.local_vars.contains_key(&pointer) {
                return Some(pointer);
            }
            let &base = access_chain_base.get(&pointer)?;
            pointer = base;
            remaining -= 1;
        }
        None
    }

    fn index_stores_and_escapes(
        &mut self,
        module: &Module,
        access_chain_base: &BTreeMap<Word, Word>,
    ) {
        for function in &module.functions {
            for block in &function.blocks {
                for instruction in &block.instructions {
                    match instruction.class.opcode {
                        Op::Store => {
                            if let (Some(pointer), Some(value)) = (
                                id_at(&instruction.operands, 0),
                                id_at(&instruction.operands, 1),
                            ) {
                                if let Some(root) = self.root_local_var(access_chain_base, pointer)
                                    && let Some(local) = self.local_vars.get_mut(&root)
                                {
                                    local.stores.push(value);
                                }
                                if self.color_outputs.contains(&pointer) {
                                    self.output_stores.push(value);
                                }
                            }
                        }
                        Op::CopyMemory => {
                            if let (Some(target), Some(source)) = (
                                id_at(&instruction.operands, 0),
                                id_at(&instruction.operands, 1),
                            ) && let Some(root) = self.root_local_var(access_chain_base, target)
                                && let Some(local) = self.local_vars.get_mut(&root)
                            {
                                local.stores.push(source);
                            }
                        }
                        _ => {}
                    }

                    for (operand_index, operand) in instruction.operands.iter().enumerate() {
                        let Some(id) = operand.id_ref_any() else {
                            continue;
                        };
                        let Some(local) = self.local_vars.get_mut(&id) else {
                            continue;
                        };
                        let direct_access = operand_index == 0
                            && matches!(instruction.class.opcode, Op::Load | Op::Store);
                        if !direct_access {
                            local.escaped = true;
                        }
                    }
                }
            }
        }
    }

    pub(super) fn all_instructions<'a>(
        &'a self,
    ) -> impl Iterator<Item = (Word, &'module Instruction)> + 'a {
        self.definitions.iter().map(|(&id, &inst)| (id, inst))
    }

    pub(super) fn result_type_of(&self, id: Word) -> Option<Word> {
        self.definitions.get(&id).and_then(|inst| inst.result_type)
    }

    pub(super) fn is_const(&self, id: Word) -> bool {
        self.types.constants.contains(&id)
    }

    pub(super) fn call_arguments_for_param(&self, param_id: Word) -> &[Word] {
        self.param_args.get(&param_id).map_or(&[], Vec::as_slice)
    }

    pub(super) fn extract_source(&self, instruction: &Instruction) -> Option<FieldSource> {
        let source = first_id(&instruction.operands)?;
        let source_is_struct = self
            .result_type_of(source)
            .is_some_and(|ty| self.types.structs.contains_key(&ty));
        if source_is_struct {
            let field = literal_u32_at(&instruction.operands, 1)?;
            Some(FieldSource::Field((source, field)))
        } else {
            Some(FieldSource::Id(source))
        }
    }

    pub(super) fn color_sources(&self, id: Word) -> Option<Vec<FieldSource>> {
        if let Some(local) = self.local_vars.get(&id) {
            if local.escaped || local.stores.is_empty() {
                return None;
            }
            return Some(
                local
                    .initializer
                    .into_iter()
                    .chain(local.stores.iter().copied())
                    .map(FieldSource::Id)
                    .collect(),
            );
        }

        let &instruction = self.definitions.get(&id)?;
        let sources = match instruction.class.opcode {
            Op::FunctionParameter => self
                .call_arguments_for_param(id)
                .iter()
                .copied()
                .map(FieldSource::Id)
                .collect(),
            Op::Load | Op::FNegate | Op::CopyObject | Op::VectorTimesScalar => {
                vec![FieldSource::Id(first_id(&instruction.operands)?)]
            }
            Op::FunctionCall => {
                let callee = first_id(&instruction.operands)?;
                self.function_returns
                    .get(&callee)?
                    .iter()
                    .copied()
                    .map(FieldSource::Id)
                    .collect()
            }
            Op::FMul | Op::FAdd | Op::FSub | Op::CompositeConstruct => instruction
                .operands
                .iter()
                .filter_map(Operand::id_ref_any)
                .map(FieldSource::Id)
                .collect(),
            Op::CompositeInsert | Op::VectorShuffle => vec![
                FieldSource::Id(id_at(&instruction.operands, 0)?),
                FieldSource::Id(id_at(&instruction.operands, 1)?),
            ],
            Op::CompositeExtract => vec![self.extract_source(instruction)?],
            Op::Select => vec![
                FieldSource::Id(id_at(&instruction.operands, 1)?),
                FieldSource::Id(id_at(&instruction.operands, 2)?),
            ],
            Op::Phi => phi_values(&instruction.operands)
                .map(FieldSource::Id)
                .collect(),
            Op::ExtInst => match self.types.glsl_op(instruction) {
                Some(GlslStd450Op::FMix) => vec![
                    FieldSource::Id(id_at(&instruction.operands, 2)?),
                    FieldSource::Id(id_at(&instruction.operands, 3)?),
                ],
                Some(op) if is_safe_color_glsl_op(op) => instruction
                    .operands
                    .iter()
                    .skip(2)
                    .filter_map(Operand::id_ref_any)
                    .map(FieldSource::Id)
                    .collect(),
                _ => return None,
            },
            _ => return None,
        };
        (!sources.is_empty()).then_some(sources)
    }

    pub(super) fn field_sources(&self, struct_id: Word, field: u32) -> Option<Vec<FieldSource>> {
        let &instruction = self.definitions.get(&struct_id)?;
        let sources = match instruction.class.opcode {
            Op::CompositeConstruct => {
                let idx = usize::try_from(field).ok()?;
                vec![FieldSource::Id(id_at(&instruction.operands, idx)?)]
            }
            Op::CompositeInsert => {
                let inserted_field = literal_u32_at(&instruction.operands, 2)?;
                if inserted_field == field {
                    vec![FieldSource::Id(id_at(&instruction.operands, 0)?)]
                } else {
                    vec![FieldSource::Field((
                        id_at(&instruction.operands, 1)?,
                        field,
                    ))]
                }
            }
            Op::CopyObject => vec![FieldSource::Field((
                first_id(&instruction.operands)?,
                field,
            ))],
            Op::Select => vec![
                FieldSource::Field((id_at(&instruction.operands, 1)?, field)),
                FieldSource::Field((id_at(&instruction.operands, 2)?, field)),
            ],
            Op::Phi => phi_values(&instruction.operands)
                .map(|incoming| FieldSource::Field((incoming, field)))
                .collect(),
            Op::Load => {
                let pointer = first_id(&instruction.operands)?;
                if let Some(local) = self.local_vars.get(&pointer)
                    && !local.escaped
                {
                    local
                        .initializer
                        .into_iter()
                        .chain(local.stores.iter().copied())
                        .map(|stored| FieldSource::Field((stored, field)))
                        .collect()
                } else {
                    vec![FieldSource::Id(pointer)]
                }
            }
            Op::FunctionCall => {
                let callee = first_id(&instruction.operands)?;
                self.function_returns
                    .get(&callee)?
                    .iter()
                    .map(|&returned| FieldSource::Field((returned, field)))
                    .collect()
            }
            Op::FunctionParameter => self
                .call_arguments_for_param(struct_id)
                .iter()
                .map(|&arg| FieldSource::Field((arg, field)))
                .collect(),
            _ => return None,
        };
        (!sources.is_empty()).then_some(sources)
    }
}
