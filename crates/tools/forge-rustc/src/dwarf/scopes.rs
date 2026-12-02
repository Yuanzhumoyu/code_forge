//! 函数持有词法与内联身份，显示名称不决定身份。
//! 机器行携带精确作用域编号，源码跨度不决定机器范围归属。
use super::collection::FunctionSignature;
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Declaration {
    pub file: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

impl Declaration {
    fn validate(&self) -> Result<(), String> {
        if self
            .file
            .as_ref()
            .is_some_and(|file| file.as_bytes().contains(&0))
        {
            return Err("debug declaration file contains a string terminator".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct InlineFunction {
    pub symbol: String,
    pub name: String,
    pub declaration: Declaration,
    pub signature: FunctionSignature,
}

#[derive(Clone, Debug)]
pub struct InlineCall {
    /// 当前作用域树自身的单态化函数表索引。
    pub function: usize,
    pub callsite: Declaration,
}

#[derive(Clone, Debug)]
pub struct Scope {
    pub parent: Option<usize>,
    pub declaration: Declaration,
    pub inlined: Option<InlineCall>,
}

impl Scope {
    pub fn root() -> Self {
        Self {
            parent: None,
            declaration: Declaration::default(),
            inlined: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeRange {
    pub begin: u64,
    pub end: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct CodeRow {
    pub offset: u64,
    pub scope: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct ScopeTree {
    scopes: Vec<Scope>,
    functions: Vec<InlineFunction>,
    root: usize,
    order: Vec<usize>,
    inline_owner: Vec<Option<usize>>,
}

impl ScopeTree {
    pub fn new(scopes: Vec<Scope>, functions: Vec<InlineFunction>) -> Result<Self, String> {
        let mut roots = scopes
            .iter()
            .enumerate()
            .filter(|(_, scope)| scope.parent.is_none())
            .map(|(id, _)| id);
        let root = roots.next().ok_or("debug scope tree has no root")?;
        if roots.next().is_some() {
            return Err("debug scope tree has multiple roots".into());
        }
        if scopes[root].inlined.is_some() {
            return Err("physical debug function root cannot be an inline call".into());
        }
        let mut symbols = HashSet::new();
        for function in &functions {
            if function.symbol.is_empty()
                || function.symbol.as_bytes().contains(&0)
                || function.name.as_bytes().contains(&0)
                || !symbols.insert(&function.symbol)
            {
                return Err("debug inline function has an invalid or duplicate identity".into());
            }
            function.declaration.validate()?;
        }
        let mut children = vec![Vec::new(); scopes.len()];
        for (id, scope) in scopes.iter().enumerate() {
            scope.declaration.validate()?;
            if let Some(call) = &scope.inlined {
                functions
                    .get(call.function)
                    .ok_or("debug inline call function is outside its owner")?;
                call.callsite.validate()?;
            }
            if let Some(parent) = scope.parent {
                children
                    .get_mut(parent)
                    .ok_or("debug scope parent is outside its function")?
                    .push(id);
            }
        }
        let mut order = Vec::with_capacity(scopes.len());
        let mut seen = vec![false; scopes.len()];
        let mut inline_owner = vec![None; scopes.len()];
        let mut work = vec![(root, None)];
        while let Some((id, inherited)) = work.pop() {
            if seen[id] {
                return Err("debug scope containment is cyclic or shared".into());
            }
            seen[id] = true;
            let owner = scopes[id].inlined.as_ref().map_or(inherited, |_| Some(id));
            inline_owner[id] = owner;
            order.push(id);
            work.extend(children[id].iter().rev().map(|child| (*child, owner)));
        }
        if seen.iter().any(|seen| !seen) {
            return Err("debug scope tree contains a detached cycle".into());
        }
        Ok(Self {
            scopes,
            functions,
            root,
            order,
            inline_owner,
        })
    }

    pub fn root(&self) -> usize {
        self.root
    }
    pub fn scopes(&self) -> &[Scope] {
        &self.scopes
    }
    pub fn functions(&self) -> &[InlineFunction] {
        &self.functions
    }
    pub fn order(&self) -> &[usize] {
        &self.order
    }

    pub fn inline_owner(&self, scope: usize) -> Result<Option<usize>, String> {
        self.inline_owner
            .get(scope)
            .copied()
            .ok_or_else(|| "debug source scope is outside its function".into())
    }

    /// 每行拥有到下一行之间的字节。重复偏移采用最后的作用域，
    /// 零字节指令没有范围，未知位置清除归属。
    /// 祖先作用域只合并后代实际拥有的机器区间。
    pub fn ranges(&self, rows: &[CodeRow], extent: u64) -> Result<Vec<Vec<CodeRange>>, String> {
        let mut result = vec![Vec::new(); self.scopes.len()];
        if extent > 0 {
            result[self.root].push(CodeRange {
                begin: 0,
                end: extent,
            });
        }
        let mut previous = None;
        for row in rows {
            if row.offset > extent || previous.is_some_and(|previous| row.offset < previous) {
                return Err("debug scope row lies outside the ordered final code extent".into());
            }
            if let Some(scope) = row.scope {
                self.inline_owner(scope)?;
            }
            previous = Some(row.offset);
        }
        for (index, row) in rows.iter().enumerate() {
            let end = rows.get(index + 1).map_or(extent, |row| row.offset);
            if row.offset == end {
                continue;
            }
            let mut scope = row.scope;
            while let Some(id) = scope {
                if id != self.root {
                    let ranges = &mut result[id];
                    if let Some(last) = ranges.last_mut()
                        && last.end == row.offset
                    {
                        last.end = end;
                    } else {
                        ranges.push(CodeRange {
                            begin: row.offset,
                            end,
                        });
                    }
                }
                scope = self.scopes[id].parent;
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn lexical(parent: usize) -> Scope {
        Scope {
            parent: Some(parent),
            ..Scope::root()
        }
    }
    fn inline(parent: usize, function: usize) -> Scope {
        Scope {
            inlined: Some(InlineCall {
                function,
                callsite: Declaration::default(),
            }),
            ..lexical(parent)
        }
    }
    fn function(symbol: &str) -> InlineFunction {
        InlineFunction {
            symbol: symbol.into(),
            name: "same display name".into(),
            declaration: Declaration::default(),
            signature: FunctionSignature::default(),
        }
    }

    #[test]
    fn nested_inline_calls_have_distinct_owners_without_display_name_identity() {
        let tree = ScopeTree::new(
            vec![
                Scope::root(),
                inline(0, 0),
                lexical(1),
                inline(2, 1),
                lexical(3),
                inline(0, 0),
            ],
            vec![function("one"), function("two")],
        )
        .unwrap();
        assert_eq!(tree.inline_owner(0).unwrap(), None);
        assert_eq!(tree.inline_owner(2).unwrap(), Some(1));
        assert_eq!(tree.inline_owner(4).unwrap(), Some(3));
        assert_eq!(tree.inline_owner(5).unwrap(), Some(5));
        assert_eq!(tree.order(), [0, 1, 2, 3, 4, 5]);
        assert!(tree.inline_owner(6).is_err());
    }

    #[test]
    fn machine_ranges_preserve_gaps_duplicate_offsets_and_unknown_scope_boundaries() {
        let tree = ScopeTree::new(
            vec![Scope::root(), lexical(0), lexical(1), lexical(0)],
            Vec::new(),
        )
        .unwrap();
        let rows = [
            CodeRow {
                offset: 4,
                scope: Some(2),
            },
            CodeRow {
                offset: 8,
                scope: Some(1),
            },
            CodeRow {
                offset: 8,
                scope: Some(3),
            },
            CodeRow {
                offset: 11,
                scope: None,
            },
            CodeRow {
                offset: 16,
                scope: Some(2),
            },
            CodeRow {
                offset: 20,
                scope: Some(0),
            },
        ];
        let ranges = tree.ranges(&rows, 24).unwrap();
        assert_eq!(ranges[0], [CodeRange { begin: 0, end: 24 }]);
        assert_eq!(
            ranges[1],
            [
                CodeRange { begin: 4, end: 8 },
                CodeRange { begin: 16, end: 20 }
            ]
        );
        assert_eq!(ranges[2], ranges[1]);
        assert_eq!(ranges[3], [CodeRange { begin: 8, end: 11 }]);
        assert!(
            tree.ranges(
                &[CodeRow {
                    offset: 24,
                    scope: Some(1)
                }],
                24
            )
            .unwrap()[1]
                .is_empty()
        );
    }

    #[test]
    fn contiguous_descendant_intervals_merge_but_dead_scopes_stay_empty() {
        let tree = ScopeTree::new(
            vec![Scope::root(), lexical(0), lexical(1), lexical(0)],
            Vec::new(),
        )
        .unwrap();
        let ranges = tree
            .ranges(
                &[
                    CodeRow {
                        offset: 0,
                        scope: Some(1),
                    },
                    CodeRow {
                        offset: 7,
                        scope: Some(2),
                    },
                    CodeRow {
                        offset: 19,
                        scope: Some(0),
                    },
                ],
                32,
            )
            .unwrap();
        assert_eq!(ranges[1], [CodeRange { begin: 0, end: 19 }]);
        assert_eq!(ranges[2], [CodeRange { begin: 7, end: 19 }]);
        assert!(ranges[3].is_empty());
        assert!(tree.ranges(&[], 0).unwrap().iter().all(Vec::is_empty));
    }

    #[test]
    fn foreign_parents_cycles_invalid_inline_origins_and_unordered_rows_are_rejected() {
        assert!(ScopeTree::new(Vec::new(), Vec::new()).is_err());
        assert!(ScopeTree::new(vec![Scope::root(), Scope::root()], Vec::new()).is_err());
        assert!(ScopeTree::new(vec![Scope::root(), lexical(99)], Vec::new()).is_err());
        assert!(ScopeTree::new(vec![Scope::root(), lexical(2), lexical(1)], Vec::new()).is_err());
        assert!(ScopeTree::new(vec![Scope::root(), inline(0, 0)], Vec::new()).is_err());
        assert!(
            ScopeTree::new(
                vec![Scope::root()],
                vec![function("same"), function("same")]
            )
            .is_err()
        );
        let tree = ScopeTree::new(vec![Scope::root(), lexical(0)], Vec::new()).unwrap();
        for rows in [
            vec![
                CodeRow {
                    offset: 9,
                    scope: Some(1),
                },
                CodeRow {
                    offset: 8,
                    scope: Some(0),
                },
            ],
            vec![CodeRow {
                offset: 33,
                scope: None,
            }],
            vec![CodeRow {
                offset: 0,
                scope: Some(2),
            }],
        ] {
            assert!(tree.ranges(&rows, 32).is_err());
        }
    }

    #[test]
    fn deep_scope_trees_validate_and_resolve_without_recursion_or_fixed_scope_capacity() {
        let mut scopes = vec![Scope::root()];
        for parent in 0..4096 {
            scopes.push(lexical(parent));
        }
        let tree = ScopeTree::new(scopes, Vec::new()).unwrap();
        let ranges = tree
            .ranges(
                &[CodeRow {
                    offset: 0,
                    scope: Some(4096),
                }],
                7,
            )
            .unwrap();
        assert!(
            ranges
                .iter()
                .all(|ranges| ranges == &[CodeRange { begin: 0, end: 7 }])
        );
    }
}
