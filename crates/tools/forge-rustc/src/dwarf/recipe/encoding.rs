//! 将表达式图编码为 DWARF 栈程序。失败边保留自身栈深度，组合时一并重定位；
//! 任一约束失效都会清空本表达式的全部操作数并退出，父操作不会继续执行。
use super::super::types::{ByteOrder, DebugLocation, ExpressionEncoding, ObjectAddress};
use super::{Node, Operation, Relation, ValueRecipe, value_max};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy)]
enum ResultMode {
    Location,
    Value,
    Property,
    Member,
}

#[derive(Default)]
struct Program {
    bytes: Vec<u8>,
    failures: Vec<(usize, usize)>,
}

impl Program {
    fn append(&mut self, child: &Self, stack_depth: usize) {
        let offset = self.bytes.len();
        self.bytes.extend(&child.bytes);
        self.failures.extend(
            child
                .failures
                .iter()
                .map(|&(at, depth)| (offset + at, stack_depth + depth)),
        );
    }

    fn reject(&mut self, stack_depth: usize) {
        self.bytes.push(0x28); // DW_OP_bra：条件成立时跳到统一的失败出口。
        self.failures.push((self.bytes.len(), stack_depth));
        self.bytes.extend([0, 0]);
    }

    fn jump(&mut self, opcode: u8) -> usize {
        self.bytes.push(opcode);
        let operand = self.bytes.len();
        self.bytes.extend([0, 0]);
        operand
    }

    fn join(&mut self, operand: usize, order: ByteOrder) -> Result<(), String> {
        let destination = self.bytes.len();
        patch(&mut self.bytes, operand, destination, order)
    }

    /// DWARF无类型算术会按CU地址宽度回绕，不能把回绕结果交付为合法地址或布局。
    /// 保留原操作数并比较完整无符号范围；任意失败仍走统一清栈出口。
    fn checked_add(&mut self, bits: u32) {
        self.bytes.extend([0x14, 0x14, 0x22]); // left,right,sum
        self.bytes.extend([0x15, 2, 0x14]); // left,right,sum,left,sum
        unsigned_operands(&mut self.bytes, bits);
        self.bytes.push(0x2b); // left > sum意味着无符号加法溢出。
        self.reject(3);
        self.bytes.extend([0x16, 0x13, 0x16, 0x13]); // 只保留sum。
    }

    fn checked_subtract(&mut self, bits: u32) {
        self.bytes.extend([0x14, 0x14]);
        unsigned_operands(&mut self.bytes, bits);
        self.bytes.push(0x2d); // left < right意味着无符号减法下溢。
        self.reject(2);
        self.bytes.push(0x1c);
    }

    fn checked_multiply(&mut self, bits: u32, order: ByteOrder) -> Result<(), String> {
        // 非零right时，left <= MAX/right等价于乘积可表示。
        // DW_OP_div/mod采用有符号运算：仅对正数HALF_MAX与低半区right求商及余数。
        // MAX/right = 2*(HALF_MAX/right) + (2*(HALF_MAX%right)+1 >= right)。
        // 高半区right的商恰好为1；零right直接保留原乘法的零结果。
        let high = 1u64 << (bits - 1);
        self.bytes.push(0x12);
        constant(&mut self.bytes, 0);
        self.bytes.push(0x29);
        let zero = self.jump(0x28);
        self.bytes.push(0x12);
        constant(&mut self.bytes, high);
        unsigned_operands(&mut self.bytes, bits);
        self.bytes.push(0x2a);
        let high_divisor = self.jump(0x28);
        constant(&mut self.bytes, high - 1);
        self.bytes.extend([0x14, 0x1b]);
        constant(&mut self.bytes, 2);
        self.bytes.push(0x1e);
        constant(&mut self.bytes, high - 1);
        self.bytes.extend([0x15, 2, 0x1d]);
        constant(&mut self.bytes, 2);
        self.bytes.push(0x1e);
        constant(&mut self.bytes, 1);
        self.bytes.extend([0x22, 0x15, 2]);
        unsigned_operands(&mut self.bytes, bits);
        self.bytes.extend([0x2a, 0x22]);
        let threshold_ready = self.jump(0x2f);
        self.join(high_divisor, order)?;
        constant(&mut self.bytes, 1);
        self.join(threshold_ready, order)?;
        self.bytes.extend([0x15, 2]); // left,right,threshold,left
        unsigned_operands(&mut self.bytes, bits);
        self.bytes.push(0x2d);
        self.reject(2);
        self.join(zero, order)?;
        self.bytes.push(0x1e);
        Ok(())
    }

    fn finish(mut self, encoding: ExpressionEncoding, mode: ResultMode) -> Result<Vec<u8>, String> {
        let order = encoding.byte_order;
        // 字段位置带有调用者压入的对象基址；加法属于成功路径，失败时一起清栈。
        let initial_depth = usize::from(matches!(mode, ResultMode::Member));
        let unavailable_piece = matches!(mode, ResultMode::Property | ResultMode::Member);
        let stack_value = matches!(mode, ResultMode::Value);
        if initial_depth != 0 {
            let old_failures = self.failures.len();
            self.checked_add(u32::from(encoding.address_bytes) * 8);
            // 字段加法已包含调用者基址；统一出口计算还会加上初始栈深度，故先扣除。
            for (_, depth) in &mut self.failures[old_failures..] {
                *depth -= initial_depth;
            }
        }
        if self.failures.is_empty() {
            if stack_value {
                self.bytes.push(0x9f);
            }
            return Ok(self.bytes);
        }
        let mut depths: BTreeMap<usize, usize> = self
            .failures
            .iter()
            .map(|&(_, depth)| (depth + initial_depth, 0))
            .collect();
        let mut exits = Vec::new();
        self.bytes.push(0x2f); // 正常值跳过清理出口。
        let success_branch = self.bytes.len();
        self.bytes.extend([0, 0]);
        for (&depth, destination) in &mut depths {
            *destination = self.bytes.len();
            self.bytes.extend(std::iter::repeat_n(0x13, depth)); // DW_OP_drop
            self.bytes.push(0x2f);
            exits.push(self.bytes.len());
            self.bytes.extend([0, 0]);
        }
        let failure = self.bytes.len();
        let mut failure_exit = None;
        if unavailable_piece {
            // 空片段只出现在失败路径；未描述的源码位均不可用。
            // 成功仍返回普通地址，消费者才会解析其真实动态类型。
            self.bytes.extend([0x93, 0]); // DW_OP_piece 0
            self.bytes.push(0x2f);
            failure_exit = Some(self.bytes.len());
            self.bytes.extend([0, 0]);
        }
        let success = self.bytes.len();
        if stack_value {
            // DW_OP_stack_value 必须结束值描述；跳转放在它之前。
            // 失败路径直接越过它，由所属消费者交付不可用结果。
            self.bytes.push(0x9f);
        }
        let end = self.bytes.len();
        for operand in exits {
            patch(
                &mut self.bytes,
                operand,
                if unavailable_piece { failure } else { end },
                order,
            )?;
        }
        patch(&mut self.bytes, success_branch, success, order)?;
        for (operand, depth) in self.failures {
            patch(
                &mut self.bytes,
                operand,
                depths[&(depth + initial_depth)],
                order,
            )?;
        }
        if let Some(operand) = failure_exit {
            patch(&mut self.bytes, operand, end, order)?;
        }
        Ok(self.bytes)
    }
}

impl ValueRecipe {
    pub fn encode(
        &self,
        encoding: ExpressionEncoding,
        default_space: u32,
    ) -> Result<Option<Vec<u8>>, String> {
        self.encode_result(encoding, default_space, ResultMode::Location)
    }

    /// 指针等源码值与位置表达式共用约束，但 DW_OP_stack_value 只在成功时执行。
    pub fn encode_value(
        &self,
        encoding: ExpressionEncoding,
        default_space: u32,
    ) -> Result<Option<Vec<u8>>, String> {
        self.encode_result(encoding, default_space, ResultMode::Value)
    }

    /// 独立消费的属性或源码位置使用空片段表示失败，成功保留普通栈值。
    pub fn encode_property(
        &self,
        encoding: ExpressionEncoding,
        default_space: u32,
    ) -> Result<Option<Vec<u8>>, String> {
        self.encode_result(encoding, default_space, ResultMode::Property)
    }

    /// 字段偏移与初始对象基址在同一程序内组合，失败路径不能继续执行加法。
    pub fn encode_member(
        &self,
        encoding: ExpressionEncoding,
        default_space: u32,
    ) -> Result<Option<Vec<u8>>, String> {
        self.encode_result(encoding, default_space, ResultMode::Member)
    }

    fn encode_result(
        &self,
        encoding: ExpressionEncoding,
        default_space: u32,
        mode: ResultMode,
    ) -> Result<Option<Vec<u8>>, String> {
        let bits = u32::from(encoding.address_bytes) * u8::BITS;
        let max = value_max(bits)?;
        let mut fragments: HashMap<_, Option<Program>> = HashMap::new();
        for recipe in self.order() {
            let get = |child: &Self| fragments[&child.key()].as_ref();
            if recipe.children().iter().any(|child| get(child).is_none()) {
                fragments.insert(recipe.key(), None);
                continue;
            }
            let mut program = Program::default();
            match recipe.0.as_ref() {
                Node::Constant(value) => {
                    if *value > max {
                        return Err("debug constant exceeds CU expression width".into());
                    }
                    constant(&mut program.bytes, *value);
                }
                Node::Object => program.bytes.push(0x97), // DW_OP_push_object_address
                Node::Frame(location) => {
                    let root = DebugLocation {
                        object: ObjectAddress::Direct { offset: 0 },
                        metadata: None,
                        ..*location
                    };
                    let Some(expression) = root.frame_expression(encoding)? else {
                        fragments.insert(recipe.key(), None);
                        continue;
                    };
                    program.bytes.extend(expression);
                }
                Node::Read {
                    address,
                    space,
                    bytes: width,
                } => {
                    if *width > encoding.address_bytes {
                        return Err(
                            "debug read requires a typed expression wider than the CU address"
                                .into(),
                        );
                    }
                    program.append(get(address).expect("available address"), 0);
                    if *space == default_space {
                        program.bytes.extend([0x94, *width]);
                    } else {
                        constant(&mut program.bytes, u64::from(*space));
                        program.bytes.extend([0x16, 0x95, *width]); // 交换后按目标地址空间读取。
                    }
                }
                Node::Binary {
                    operation,
                    left,
                    right,
                } => {
                    program.append(get(left).expect("available left operand"), 0);
                    program.append(get(right).expect("available right operand"), 1);
                    match operation {
                        Operation::Add => program.checked_add(bits),
                        Operation::Subtract => program.checked_subtract(bits),
                        Operation::Multiply => {
                            program.checked_multiply(bits, encoding.byte_order)?;
                        }
                        Operation::Minimum | Operation::Maximum => {
                            program.bytes.extend([0x14, 0x14]);
                            unsigned_operands(&mut program.bytes, bits);
                            program
                                .bytes
                                .push(if matches!(operation, Operation::Maximum) {
                                    0x2d
                                } else {
                                    0x2b
                                });
                            branch(&mut program.bytes, encoding.byte_order, 0x28, 4);
                            program.bytes.push(0x13);
                            branch(&mut program.bytes, encoding.byte_order, 0x2f, 2);
                            program.bytes.extend([0x16, 0x13]);
                        }
                        Operation::AlignUp => {
                            // 对齐自身须有效，加上align-1也须可表示；掩码不能隐藏进位。
                            program.bytes.extend([0x12, 0x12]);
                            constant(&mut program.bytes, 1);
                            program.bytes.extend([0x1c, 0x1a]);
                            constant(&mut program.bytes, 0);
                            program.bytes.extend([0x2e, 0x14]);
                            constant(&mut program.bytes, 0);
                            program.bytes.extend([0x29, 0x21]);
                            program.reject(2);
                            constant(&mut program.bytes, 1);
                            program.bytes.push(0x1c);
                            program.checked_add(bits);
                            program.append(get(right).expect("available alignment"), 1);
                            program.bytes.extend([0x1f, 0x1a]);
                        }
                    }
                }
                Node::Alignment(value) => {
                    program.append(get(value).expect("available alignment"), 0);
                    program.bytes.extend([0x12, 0x12]);
                    constant(&mut program.bytes, 1);
                    program.bytes.extend([0x1c, 0x1a]);
                    constant(&mut program.bytes, 0);
                    program.bytes.extend([0x2e, 0x14]);
                    constant(&mut program.bytes, 0);
                    program.bytes.extend([0x29, 0x21]);
                    program.reject(1);
                }
                Node::Require { value, dependency } => {
                    program.append(get(value).expect("available value"), 0);
                    program.append(get(dependency).expect("available dependency"), 1);
                    program.bytes.push(0x13); // DW_OP_drop：依赖只决定可用性。
                }
                Node::Guard {
                    value,
                    left,
                    right,
                    relation,
                } => {
                    program.append(get(value).expect("available guarded value"), 0);
                    program.append(get(left).expect("available left bound"), 1);
                    program.append(get(right).expect("available right bound"), 2);
                    if !matches!(relation, Relation::Equal) {
                        unsigned_operands(&mut program.bytes, bits);
                    }
                    program.bytes.push(match relation {
                        Relation::LessThan => 0x2a,
                        Relation::LessEqual => 0x2b,
                        Relation::Equal => 0x2e,
                    });
                    program.reject(1);
                }
            }
            fragments.insert(recipe.key(), Some(program));
        }
        fragments
            .remove(&self.key())
            .expect("root expression was emitted")
            .map(|program| program.finish(encoding, mode))
            .transpose()
    }
}

fn unsigned_operands(bytes: &mut Vec<u8>, bits: u32) {
    // DWARF 比较采用有符号整数；翻转双方符号位，保留完整无符号顺序。
    constant(bytes, 1u64 << (bits - 1));
    bytes.extend([0x27, 0x16]);
    constant(bytes, 1u64 << (bits - 1));
    bytes.extend([0x27, 0x16]);
}

fn constant(bytes: &mut Vec<u8>, mut value: u64) {
    bytes.push(0x10);
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        bytes.push(byte | if value == 0 { 0 } else { 0x80 });
        if value == 0 {
            break;
        }
    }
}

fn branch(bytes: &mut Vec<u8>, order: ByteOrder, opcode: u8, distance: i16) {
    bytes.push(opcode);
    bytes.extend(match order {
        ByteOrder::Little => distance.to_le_bytes(),
        ByteOrder::Big => distance.to_be_bytes(),
    });
}

fn patch(
    bytes: &mut [u8],
    operand: usize,
    destination: usize,
    order: ByteOrder,
) -> Result<(), String> {
    let distance = i16::try_from(destination as i128 - (operand as i128 + 2))
        .map_err(|_| "debug conditional expression exceeds DWARF branch range")?;
    bytes[operand..operand + 2].copy_from_slice(&match order {
        ByteOrder::Little => distance.to_le_bytes(),
        ByteOrder::Big => distance.to_be_bytes(),
    });
    Ok(())
}
