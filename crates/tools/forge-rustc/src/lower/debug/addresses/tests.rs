//! 构造真实 MIR 控制流，验证借用调试记录的路径、重赋值与存活边界。
use super::*;
use rustc_index::IndexVec;
use rustc_span::DUMMY_SP;

fn info(scope: usize) -> mir::SourceInfo {
    mir::SourceInfo {
        span: DUMMY_SP,
        scope: mir::SourceScope::from_usize(scope),
    }
}
fn statement(
    scope: usize,
    kind: mir::StatementKind<'static>,
    debug: Option<mir::StmtDebugInfo<'static>>,
) -> mir::Statement<'static> {
    let mut result = mir::Statement::new(info(scope), kind);
    if let Some(debug) = debug {
        result.debuginfos.push(debug);
    }
    result
}
fn borrow() -> mir::StmtDebugInfo<'static> {
    mir::StmtDebugInfo::AssignRef(mir::Local::from_usize(2), mir::Local::from_usize(1).into())
}
fn block(
    statements: Vec<mir::Statement<'static>>,
    scope: usize,
    kind: mir::TerminatorKind<'static>,
) -> mir::BasicBlockData<'static> {
    mir::BasicBlockData::new_stmts(
        statements,
        mir::Terminator {
            source_info: info(scope),
            kind,
        },
        false,
    )
}
fn body(blocks: Vec<mir::BasicBlockData<'static>>) -> mir::Body<'static> {
    let mut body = mir::Body::new_cfg_only(IndexVec::from_raw(blocks));
    for scope in 0..3 {
        body.source_scopes.push(mir::SourceScopeData {
            span: DUMMY_SP,
            parent_scope: (scope > 0).then_some(mir::OUTERMOST_SOURCE_SCOPE),
            inlined: None,
            inlined_parent_scope: None,
            local_data: mir::ClearCrossCrate::Clear,
        });
    }
    body
}
fn recovered(body: &mir::Body<'static>) -> bool {
    SourceAddresses::collect(body)
        .get(mir::Local::from_usize(2), mir::SourceScope::from_usize(1))
        .is_some()
}

#[test]
fn retained_reference_is_available_only_after_definition_and_before_storage_death() {
    let statements = vec![
        statement(0, mir::StatementKind::Nop, Some(borrow())),
        statement(1, mir::StatementKind::Nop, None),
    ];
    let complete = body(vec![block(
        statements.clone(),
        1,
        mir::TerminatorKind::Return,
    )]);
    assert!(recovered(&complete));
    for root in [1, 2] {
        let mut expired = statements.clone();
        expired.push(statement(
            0,
            mir::StatementKind::StorageDead(mir::Local::from_usize(root)),
            None,
        ));
        expired.push(statement(1, mir::StatementKind::Nop, None));
        assert!(!recovered(&body(vec![block(
            expired,
            0,
            mir::TerminatorKind::Return
        )])));
    }
    let before = body(vec![block(
        vec![
            statement(1, mir::StatementKind::Nop, None),
            statement(0, mir::StatementKind::Nop, Some(borrow())),
        ],
        1,
        mir::TerminatorKind::Return,
    )]);
    assert!(!recovered(&before));
}

#[test]
fn joins_require_the_address_on_every_path_and_loops_preserve_valid_definitions() {
    let bb = mir::BasicBlock::from_usize;
    let branch = mir::TerminatorKind::SwitchInt {
        discr: mir::Operand::Copy(mir::Local::from_usize(0).into()),
        targets: mir::SwitchTargets::new([(0, bb(1))].into_iter(), bb(2)),
    };
    let missing = body(vec![
        block(vec![], 0, branch.clone()),
        block(
            vec![statement(0, mir::StatementKind::Nop, Some(borrow()))],
            0,
            mir::TerminatorKind::Goto {
                target: bb(3),
                loop_hint_attrs: Default::default(),
            },
        ),
        block(
            vec![],
            0,
            mir::TerminatorKind::Goto {
                target: bb(3),
                loop_hint_attrs: Default::default(),
            },
        ),
        block(vec![], 1, mir::TerminatorKind::Return),
    ]);
    assert!(!recovered(&missing));
    let complete = body(vec![
        block(
            vec![statement(0, mir::StatementKind::Nop, Some(borrow()))],
            0,
            branch,
        ),
        block(
            vec![],
            1,
            mir::TerminatorKind::Goto {
                target: bb(3),
                loop_hint_attrs: Default::default(),
            },
        ),
        block(
            vec![],
            1,
            mir::TerminatorKind::Goto {
                target: bb(3),
                loop_hint_attrs: Default::default(),
            },
        ),
        block(
            vec![],
            1,
            mir::TerminatorKind::Goto {
                target: bb(1),
                loop_hint_attrs: Default::default(),
            },
        ),
    ]);
    assert!(recovered(&complete));
}

#[test]
fn invalidation_multiple_definitions_and_runtime_writes_reject_static_recovery() {
    for second in [
        statement(1, mir::StatementKind::Nop, Some(borrow())),
        statement(
            1,
            mir::StatementKind::Nop,
            Some(mir::StmtDebugInfo::InvalidAssign(mir::Local::from_usize(2))),
        ),
        statement(
            1,
            mir::StatementKind::Assign(Box::new((
                mir::Local::from_usize(2).into(),
                mir::Rvalue::Use(
                    mir::Operand::Copy(mir::Local::from_usize(3).into()),
                    mir::WithRetag::No,
                ),
            ))),
            None,
        ),
    ] {
        let body = body(vec![block(
            vec![
                statement(0, mir::StatementKind::Nop, Some(borrow())),
                second,
            ],
            1,
            mir::TerminatorKind::Return,
        )]);
        assert!(!recovered(&body));
    }
    let mut last = block(vec![], 1, mir::TerminatorKind::Return);
    last.after_last_stmt_debuginfos.push(borrow());
    assert!(recovered(&body(vec![last])));
}

#[test]
fn moved_or_dropped_referents_stop_address_recovery_even_when_their_frame_slot_survives() {
    let moved = body(vec![block(
        vec![
            statement(0, mir::StatementKind::Nop, Some(borrow())),
            statement(
                0,
                mir::StatementKind::Assign(Box::new((
                    mir::Local::from_usize(3).into(),
                    mir::Rvalue::Use(
                        mir::Operand::Move(mir::Local::from_usize(1).into()),
                        mir::WithRetag::No,
                    ),
                ))),
                None,
            ),
            statement(1, mir::StatementKind::Nop, None),
        ],
        1,
        mir::TerminatorKind::Return,
    )]);
    assert!(!recovered(&moved));
    let dropped = body(vec![
        block(
            vec![statement(0, mir::StatementKind::Nop, Some(borrow()))],
            0,
            mir::TerminatorKind::Drop {
                place: mir::Local::from_usize(1).into(),
                target: mir::BasicBlock::from_usize(1),
                unwind: mir::UnwindAction::Unreachable,
                replace: false,
                drop: None,
            },
        ),
        block(vec![], 1, mir::TerminatorKind::Return),
    ]);
    assert!(!recovered(&dropped));
}

#[test]
fn descriptor_projection_accepts_one_leading_load_and_fixed_sequence_views() {
    let dereference = mir::ProjectionElem::Deref;
    let index = mir::ProjectionElem::ConstantIndex {
        offset: 1,
        min_length: 2,
        from_end: true,
    };
    let slice = mir::ProjectionElem::Subslice {
        from: 1,
        to: 1,
        from_end: true,
    };
    for projections in [
        vec![dereference, index],
        vec![dereference, slice, index],
        vec![slice, index],
    ] {
        assert!(stable_projections(projections.into_iter()));
    }
    for projections in [
        vec![dereference, dereference],
        vec![slice, dereference],
        vec![
            dereference,
            mir::ProjectionElem::Index(mir::Local::from_usize(3)),
        ],
    ] {
        assert!(!stable_projections(projections.into_iter()));
    }
}

#[test]
fn loaded_descriptor_reassignment_ends_the_same_all_path_address_lifetime() {
    let local = mir::Local::from_usize(2);
    let place = mir::Place::from(mir::Local::from_usize(1));
    let definition = Definition {
        place,
        location: mir::Location {
            block: mir::START_BLOCK,
            statement_index: 0,
        },
        before: true,
        descriptor: true,
    };
    let complete = vec![
        statement(0, mir::StatementKind::Nop, Some(borrow())),
        statement(1, mir::StatementKind::Nop, None),
    ];
    let scope = mir::SourceScope::from_usize(1);
    assert!(
        valid_scopes(
            &body(vec![block(
                complete.clone(),
                1,
                mir::TerminatorKind::Return
            )]),
            local,
            definition
        )
        .contains(&scope)
    );
    let mut reassigned = complete;
    reassigned.push(statement(
        0,
        mir::StatementKind::Assign(Box::new((
            place,
            mir::Rvalue::Use(
                mir::Operand::Copy(mir::Local::from_usize(3).into()),
                mir::WithRetag::No,
            ),
        ))),
        None,
    ));
    reassigned.push(statement(1, mir::StatementKind::Nop, None));
    assert!(
        !valid_scopes(
            &body(vec![block(reassigned, 1, mir::TerminatorKind::Return)]),
            local,
            definition
        )
        .contains(&scope)
    );
    for context in [
        PlaceContext::MutatingUse(MutatingUseContext::Store),
        PlaceContext::MutatingUse(MutatingUseContext::Borrow),
        PlaceContext::NonMutatingUse(NonMutatingUseContext::RawBorrow),
    ] {
        let mut lifetime = AddressLifetime {
            local,
            root: place.local,
            descriptor: true,
            ended: false,
        };
        lifetime.visit_place(&place, context, definition.location);
        assert!(lifetime.ended);
    }
}
