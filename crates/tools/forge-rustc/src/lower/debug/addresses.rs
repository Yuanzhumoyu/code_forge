//! 消费 rustc 保留的 AssignRef；只有所有控制流路径上持续有效的地址，
//! 才能作为整个源码作用域的值描述发布。
use rustc_middle::mir::{
    self,
    visit::{MutatingUseContext, NonMutatingUseContext, PlaceContext, Visitor},
};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy)]
struct Definition<'tcx> {
    place: mir::Place<'tcx>,
    location: mir::Location,
    before: bool,
    descriptor: bool,
}

struct Definitions<'a, 'tcx> {
    body: &'a mir::Body<'tcx>,
    values: HashMap<mir::Local, Definition<'tcx>>,
    invalid: HashSet<mir::Local>,
    escaped: HashSet<mir::Local>,
}

impl<'tcx> Definitions<'_, 'tcx> {
    fn record(&mut self, info: &mir::StmtDebugInfo<'tcx>, location: mir::Location, before: bool) {
        match *info {
            mir::StmtDebugInfo::AssignRef(local, place) => {
                if self
                    .values
                    .insert(
                        local,
                        Definition {
                            place,
                            location,
                            before,
                            descriptor: place.is_indirect_first_projection(),
                        },
                    )
                    .is_some()
                {
                    self.invalid.insert(local);
                }
            }
            mir::StmtDebugInfo::InvalidAssign(local) => {
                self.invalid.insert(local);
            }
        }
    }
}

impl<'tcx> Visitor<'tcx> for Definitions<'_, 'tcx> {
    fn visit_statement_debuginfo(
        &mut self,
        info: &mir::StmtDebugInfo<'tcx>,
        location: mir::Location,
    ) {
        self.record(info, location, true);
    }

    fn visit_statement(&mut self, statement: &mir::Statement<'tcx>, location: mir::Location) {
        if let Some(info) = statement.kind.as_debuginfo() {
            self.record(&info, location, false);
        }
        self.super_statement(statement, location);
    }

    fn visit_place(
        &mut self,
        place: &mir::Place<'tcx>,
        context: PlaceContext,
        location: mir::Location,
    ) {
        if !place.is_indirect()
            && (context.is_address_of()
                || context == PlaceContext::MutatingUse(MutatingUseContext::Borrow))
        {
            self.escaped.insert(place.local);
        }
        // 修改被指对象不会重新赋值指针；指针槽逃逸、普通写入或 Move
        // 会使它的静态地址来源失效。
        if !place.is_indirect()
            && (context.is_mutating_use()
                || context.is_address_of()
                || context == PlaceContext::NonMutatingUse(NonMutatingUseContext::Move))
        {
            let borrow_assignment = context == PlaceContext::MutatingUse(MutatingUseContext::Store)
                && self.body.basic_blocks[location.block].statements.get(location.statement_index)
                    .is_some_and(|statement| matches!(statement.kind.as_debuginfo(),
                        Some(mir::StmtDebugInfo::AssignRef(local, _)) if Some(local) == place.as_local()));
            if !borrow_assignment {
                self.invalid.insert(place.local);
            }
        }
    }
}

pub(super) struct SourceAddresses<'tcx> {
    values: HashMap<(mir::Local, mir::SourceScope), mir::Place<'tcx>>,
}

impl<'tcx> SourceAddresses<'tcx> {
    pub fn collect(body: &mir::Body<'tcx>) -> Self {
        let mut definitions = Definitions {
            body,
            values: HashMap::new(),
            invalid: HashSet::new(),
            escaped: HashSet::new(),
        };
        for (block, data) in mir::traversal::reverse_postorder(body) {
            definitions.visit_basic_block_data(block, data);
        }
        let mut values = HashMap::new();
        for (local, definition) in definitions.values {
            if definitions.invalid.contains(&local) {
                continue;
            }
            // 描述符只允许在开头解引用一次，后续投影不再加载其他指针。
            // 描述符重赋值和存储失效参与必然性分析；槽地址逃逸则拒绝恢复。
            if !stable_projections(definition.place.projection.iter())
                || (definition.descriptor && definitions.escaped.contains(&definition.place.local))
            {
                continue;
            }
            for scope in valid_scopes(body, local, definition) {
                values.insert((local, scope), definition.place);
            }
        }
        Self { values }
    }

    pub fn get(&self, local: mir::Local, scope: mir::SourceScope) -> Option<mir::Place<'tcx>> {
        self.values.get(&(local, scope)).copied()
    }
}

fn stable_projections<'tcx>(projections: impl Iterator<Item = mir::PlaceElem<'tcx>>) -> bool {
    projections
        .enumerate()
        .all(|(index, projection)| match projection {
            mir::ProjectionElem::Deref => index == 0,
            mir::ProjectionElem::Field(..)
            | mir::ProjectionElem::ConstantIndex { .. }
            | mir::ProjectionElem::Subslice { .. }
            | mir::ProjectionElem::Downcast(..) => true,
            _ => false,
        })
}

fn valid_scopes<'tcx>(
    body: &mir::Body<'tcx>,
    local: mir::Local,
    definition: Definition<'tcx>,
) -> HashSet<mir::SourceScope> {
    let blocks = body.basic_blocks.reverse_postorder();
    let reachable: HashSet<_> = blocks.iter().copied().collect();
    let predecessors = body.basic_blocks.predecessors();
    // 必然性分析：所有可达前驱都持有有效定义，汇合点才有效。
    // 从格的顶部迭代，函数入口显式不可用，直到各块输出稳定。
    let mut outgoing = vec![true; body.basic_blocks.len()];
    let incoming = |block: mir::BasicBlock, outgoing: &[bool]| {
        block != mir::START_BLOCK
            && predecessors[block]
                .iter()
                .filter(|predecessor| reachable.contains(predecessor))
                .all(|predecessor| outgoing[predecessor.index()])
    };
    loop {
        let mut changed = false;
        for &block in blocks {
            let state = walk_block(
                body,
                block,
                local,
                definition,
                incoming(block, &outgoing),
                |_, _| {},
            );
            changed |= state != outgoing[block.index()];
            outgoing[block.index()] = state;
        }
        if !changed {
            break;
        }
    }
    let mut seen = HashSet::new();
    let mut invalid = HashSet::new();
    for &block in blocks {
        walk_block(
            body,
            block,
            local,
            definition,
            incoming(block, &outgoing),
            |mut scope, available| {
                loop {
                    seen.insert(scope);
                    if !available {
                        invalid.insert(scope);
                    }
                    let Some(parent) = body.source_scopes[scope].parent_scope else {
                        break;
                    };
                    scope = parent;
                }
            },
        );
    }
    seen.retain(|scope| !invalid.contains(scope));
    seen
}

fn walk_block<'tcx>(
    body: &mir::Body<'tcx>,
    block: mir::BasicBlock,
    local: mir::Local,
    definition: Definition<'tcx>,
    mut available: bool,
    mut observe: impl FnMut(mir::SourceScope, bool),
) -> bool {
    let data = &body.basic_blocks[block];
    for (index, statement) in data.statements.iter().enumerate() {
        let here = definition.location
            == (mir::Location {
                block,
                statement_index: index,
            });
        if here && definition.before {
            available = true;
        }
        observe(statement.source_info.scope, available);
        let mut lifetime = AddressLifetime {
            local,
            root: definition.place.local,
            descriptor: definition.descriptor,
            ended: false,
        };
        lifetime.visit_statement(
            statement,
            mir::Location {
                block,
                statement_index: index,
            },
        );
        if lifetime.ended {
            available = false;
        }
        if here && !definition.before {
            available = true;
        }
    }
    if definition.before && definition.location == body.terminator_loc(block) {
        available = true;
    }
    observe(data.terminator().source_info.scope, available);
    let mut lifetime = AddressLifetime {
        local,
        root: definition.place.local,
        descriptor: definition.descriptor,
        ended: false,
    };
    lifetime.visit_terminator(data.terminator(), body.terminator_loc(block));
    if lifetime.ended {
        available = false;
    }
    available
}

/// 存储编号仍在帧表中，也不代表对象仍活着；Move、Drop 或存储重用
/// 都必须终止其旧借用地址，避免调试器读取陈旧字节。
struct AddressLifetime {
    local: mir::Local,
    root: mir::Local,
    descriptor: bool,
    ended: bool,
}

impl<'tcx> Visitor<'tcx> for AddressLifetime {
    fn visit_statement_debuginfo(&mut self, _: &mir::StmtDebugInfo<'tcx>, _: mir::Location) {}

    fn visit_local(&mut self, local: mir::Local, context: PlaceContext, _: mir::Location) {
        if (local == self.local || local == self.root) && context.is_storage_marker() {
            self.ended = true;
        }
    }

    fn visit_place(&mut self, place: &mir::Place<'tcx>, context: PlaceContext, _: mir::Location) {
        if place.local == self.root
            && !place.is_indirect()
            && (context.is_drop()
                || (self.descriptor && (context.is_mutating_use() || context.is_address_of()))
                || context == PlaceContext::NonMutatingUse(NonMutatingUseContext::Move))
        {
            self.ended = true;
        }
    }
}

#[cfg(test)]
mod tests;
