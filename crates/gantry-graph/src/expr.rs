use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::limits::{MAX_EXPR_BYTES, MAX_EXPR_DEPTH, MAX_EXPR_OPS};

/// REV-09: Structured errors returned by the safe restricted Decision / Loop expression engine.
/// No silent type coercions or fallback evaluations are allowed.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(tag = "code", content = "details")]
pub enum ExprError {
    #[error("expression exceeds maximum length ({len} > {max})")]
    TooLong { len: usize, max: usize },

    #[error("expression parse error at offset {offset}: {message}")]
    ParseError { offset: usize, message: String },

    #[error("expression exceeds maximum nesting depth ({max})")]
    MaxDepthExceeded { max: usize },

    #[error("expression evaluation budget exhausted ({max} operations)")]
    OpBudgetExceeded { max: usize },

    #[error("missing path in evaluation context: {path}")]
    MissingPath { path: String },

    #[error("type mismatch in operator '{op}': {message}")]
    TypeMismatch { op: String, message: String },

    #[error("expression must evaluate to a boolean, got {actual_type}")]
    ExpectedBoolean { actual_type: String },
}

/// Typed, immutable evaluation context for `DecisionNode` and `BoundedLoopNode` conditions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalContext {
    pub inputs: Value,
    pub nodes: Value,
    pub loop_state: Value,
    pub budget: Value,
}

impl EvalContext {
    pub fn new(inputs: Value, nodes: Value, loop_state: Value, budget: Value) -> Self {
        Self {
            inputs,
            nodes,
            loop_state,
            budget,
        }
    }

    pub fn lookup_path(&self, path: &str) -> Option<&Value> {
        if let Some(rest) = path.strip_prefix("$.") {
            let mut segments = rest.split('.');
            let root_seg = segments.next()?;
            let mut current = self.root_value(root_seg)?;
            for seg in segments {
                current = descend(current, seg)?;
            }
            return Some(current);
        }

        if let Some(rest) = path.strip_prefix('/') {
            let mut segments = rest.split('/');
            let root_seg = segments.next()?;
            let mut current = self.root_value(root_seg)?;
            for seg in segments {
                let unescaped = seg.replace("~1", "/").replace("~0", "~");
                current = descend(current, &unescaped)?;
            }
            return Some(current);
        }

        None
    }

    fn root_value(&self, seg: &str) -> Option<&Value> {
        match seg {
            "inputs" => Some(&self.inputs),
            "nodes" => Some(&self.nodes),
            "loop" => Some(&self.loop_state),
            "budget" => Some(&self.budget),
            _ => None,
        }
    }
}

fn descend<'a>(current: &'a Value, seg: &str) -> Option<&'a Value> {
    match current {
        Value::Object(map) => map.get(seg),
        Value::Array(arr) => {
            let idx: usize = seg.parse().ok()?;
            arr.get(idx)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    LParen,
    RParen,
    And,
    Or,
    Not,
    Exists,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Bool(bool),
    Null,
    Int(i64),
    Float(f64),
    Str(String),
    Path(String),
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CompareOp {
    fn as_str(self) -> &'static str {
        match self {
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
        }
    }
}

/// Compiled AST of the restricted safe expression language (REV-09).
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Or(Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Compare {
        op: CompareOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Exists(String),
    Path(String),
    Literal(Value),
}

/// Parses a restricted expression string without executing anything.
pub fn parse_expression(src: &str) -> Result<Expr, ExprError> {
    if src.len() > MAX_EXPR_BYTES {
        return Err(ExprError::TooLong {
            len: src.len(),
            max: MAX_EXPR_BYTES,
        });
    }
    let tokens = tokenize(src)?;
    if tokens.is_empty() {
        return Err(ExprError::ParseError {
            offset: 0,
            message: "expression must not be empty".to_string(),
        });
    }
    let mut parser = Parser { tokens, pos: 0 };
    let expr = parser.parse_or(0)?;
    if parser.pos < parser.tokens.len() {
        let tok = &parser.tokens[parser.pos];
        return Err(ExprError::ParseError {
            offset: tok.offset,
            message: format!("unexpected trailing token {:?}", tok.kind),
        });
    }
    Ok(expr)
}

/// Evaluates a parsed expression strictly into a boolean against an immutable `EvalContext`.
pub fn evaluate_bool_expression(expr: &Expr, ctx: &EvalContext) -> Result<bool, ExprError> {
    let mut ops = 0usize;
    let val = eval_expr(expr, ctx, &mut ops)?;
    match val {
        Value::Bool(b) => Ok(b),
        other => Err(ExprError::ExpectedBoolean {
            actual_type: value_type_name(&other).to_string(),
        }),
    }
}

/// Convenience helper: parse and evaluate in one deterministic step.
pub fn eval_condition_str(src: &str, ctx: &EvalContext) -> Result<bool, ExprError> {
    let ast = parse_expression(src)?;
    evaluate_bool_expression(&ast, ctx)
}

fn tokenize(src: &str) -> Result<Vec<Token>, ExprError> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut tokens = Vec::new();

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        match b {
            b'(' => {
                tokens.push(Token {
                    kind: TokenKind::LParen,
                    offset: start,
                });
                i += 1;
            }
            b')' => {
                tokens.push(Token {
                    kind: TokenKind::RParen,
                    offset: start,
                });
                i += 1;
            }
            b'=' if i + 1 < bytes.len() && bytes[i + 1] == b'=' => {
                tokens.push(Token {
                    kind: TokenKind::Eq,
                    offset: start,
                });
                i += 2;
            }
            b'!' if i + 1 < bytes.len() && bytes[i + 1] == b'=' => {
                tokens.push(Token {
                    kind: TokenKind::Ne,
                    offset: start,
                });
                i += 2;
            }
            b'<' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::Le,
                        offset: start,
                    });
                    i += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Lt,
                        offset: start,
                    });
                    i += 1;
                }
            }
            b'>' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token {
                        kind: TokenKind::Ge,
                        offset: start,
                    });
                    i += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Gt,
                        offset: start,
                    });
                    i += 1;
                }
            }
            b'"' | b'\'' => {
                let quote = b;
                i += 1;
                let mut out = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    let ch = src[i..].chars().next().unwrap();
                    if ch as u32 == quote as u32 {
                        i += ch.len_utf8();
                        closed = true;
                        break;
                    }
                    if ch == '\\' {
                        i += 1;
                        if i >= bytes.len() {
                            return Err(ExprError::ParseError {
                                offset: start,
                                message: "unterminated escape in string literal".to_string(),
                            });
                        }
                        let esc = src[i..].chars().next().unwrap();
                        match esc {
                            'n' => out.push('\n'),
                            'r' => out.push('\r'),
                            't' => out.push('\t'),
                            '\\' => out.push('\\'),
                            '"' => out.push('"'),
                            '\'' => out.push('\''),
                            other => {
                                return Err(ExprError::ParseError {
                                    offset: i,
                                    message: format!("unsupported escape sequence '\\{other}'"),
                                });
                            }
                        }
                        i += esc.len_utf8();
                    } else {
                        out.push(ch);
                        i += ch.len_utf8();
                    }
                }
                if !closed {
                    return Err(ExprError::ParseError {
                        offset: start,
                        message: "unterminated string literal".to_string(),
                    });
                }
                tokens.push(Token {
                    kind: TokenKind::Str(out),
                    offset: start,
                });
            }
            b'$' => {
                if i + 1 >= bytes.len() || bytes[i + 1] != b'.' {
                    return Err(ExprError::ParseError {
                        offset: start,
                        message: "path must start with '$.'".to_string(),
                    });
                }
                i += 2;
                let seg_start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'-' | b'.'))
                {
                    i += 1;
                }
                if i == seg_start || src[start..i].ends_with('.') || src[start..i].contains("..") {
                    return Err(ExprError::ParseError {
                        offset: start,
                        message: format!("malformed path '{}'", &src[start..i]),
                    });
                }
                let path = src[start..i].to_string();
                validate_path_root(&path, start)?;
                tokens.push(Token {
                    kind: TokenKind::Path(path),
                    offset: start,
                });
            }
            b'/' => {
                i += 1;
                let seg_start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric()
                        || matches!(bytes[i], b'_' | b'-' | b'/' | b'~'))
                {
                    i += 1;
                }
                if i == seg_start || src[start..i].ends_with('/') || src[start..i].contains("//") {
                    return Err(ExprError::ParseError {
                        offset: start,
                        message: format!("malformed JSON pointer '{}'", &src[start..i]),
                    });
                }
                let path = src[start..i].to_string();
                validate_path_root(&path, start)?;
                tokens.push(Token {
                    kind: TokenKind::Path(path),
                    offset: start,
                });
            }
            b'-' | b'0'..=b'9' => {
                if b == b'-' {
                    i += 1;
                    if i >= bytes.len() || !bytes[i].is_ascii_digit() {
                        return Err(ExprError::ParseError {
                            offset: start,
                            message: "unexpected '-' outside numeric literal".to_string(),
                        });
                    }
                }
                let mut is_float = false;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'.' {
                    is_float = true;
                    i += 1;
                    let frac_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == frac_start {
                        return Err(ExprError::ParseError {
                            offset: start,
                            message: "malformed float literal".to_string(),
                        });
                    }
                }
                let raw = &src[start..i];
                if is_float {
                    let parsed = raw.parse::<f64>().map_err(|_| ExprError::ParseError {
                        offset: start,
                        message: format!("invalid float literal '{raw}'"),
                    })?;
                    tokens.push(Token {
                        kind: TokenKind::Float(parsed),
                        offset: start,
                    });
                } else {
                    let parsed = raw.parse::<i64>().map_err(|_| ExprError::ParseError {
                        offset: start,
                        message: format!("invalid integer literal '{raw}'"),
                    })?;
                    tokens.push(Token {
                        kind: TokenKind::Int(parsed),
                        offset: start,
                    });
                }
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &src[start..i];
                let kind = match word {
                    "and" => TokenKind::And,
                    "or" => TokenKind::Or,
                    "not" => TokenKind::Not,
                    "exists" => TokenKind::Exists,
                    "true" => TokenKind::Bool(true),
                    "false" => TokenKind::Bool(false),
                    "null" => TokenKind::Null,
                    other => {
                        return Err(ExprError::ParseError {
                            offset: start,
                            message: format!(
                                "unsupported identifier '{other}' (use '$.inputs...' or '/inputs...' paths)"
                            ),
                        });
                    }
                };
                tokens.push(Token {
                    kind,
                    offset: start,
                });
            }
            other => {
                return Err(ExprError::ParseError {
                    offset: start,
                    message: format!("forbidden character '{}'", other as char),
                });
            }
        }
    }

    Ok(tokens)
}

fn validate_path_root(path: &str, offset: usize) -> Result<(), ExprError> {
    let root = if let Some(rest) = path.strip_prefix("$.") {
        rest.split('.').next().unwrap_or("")
    } else if let Some(rest) = path.strip_prefix('/') {
        rest.split('/').next().unwrap_or("")
    } else {
        ""
    };

    if matches!(root, "inputs" | "nodes" | "loop" | "budget") {
        Ok(())
    } else {
        Err(ExprError::ParseError {
            offset,
            message: format!(
                "path root '{root}' is not allowed (permitted roots: inputs, nodes, loop, budget)"
            ),
        })
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        if self.pos < self.tokens.len() {
            let tok = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(tok)
        } else {
            None
        }
    }

    fn check_depth(depth: usize) -> Result<(), ExprError> {
        if depth > MAX_EXPR_DEPTH {
            Err(ExprError::MaxDepthExceeded {
                max: MAX_EXPR_DEPTH,
            })
        } else {
            Ok(())
        }
    }

    fn parse_or(&mut self, depth: usize) -> Result<Expr, ExprError> {
        Self::check_depth(depth)?;
        let mut left = self.parse_and(depth + 1)?;
        while matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Or)) {
            self.next();
            let right = self.parse_and(depth + 1)?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self, depth: usize) -> Result<Expr, ExprError> {
        Self::check_depth(depth)?;
        let mut left = self.parse_not(depth + 1)?;
        while matches!(self.peek().map(|t| &t.kind), Some(TokenKind::And)) {
            self.next();
            let right = self.parse_not(depth + 1)?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_not(&mut self, depth: usize) -> Result<Expr, ExprError> {
        Self::check_depth(depth)?;
        if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Not)) {
            self.next();
            let inner = self.parse_not(depth + 1)?;
            return Ok(Expr::Not(Box::new(inner)));
        }
        self.parse_comparison(depth + 1)
    }

    fn parse_comparison(&mut self, depth: usize) -> Result<Expr, ExprError> {
        Self::check_depth(depth)?;
        let left = self.parse_primary(depth + 1)?;
        let op = match self.peek().map(|t| &t.kind) {
            Some(TokenKind::Eq) => Some(CompareOp::Eq),
            Some(TokenKind::Ne) => Some(CompareOp::Ne),
            Some(TokenKind::Lt) => Some(CompareOp::Lt),
            Some(TokenKind::Le) => Some(CompareOp::Le),
            Some(TokenKind::Gt) => Some(CompareOp::Gt),
            Some(TokenKind::Ge) => Some(CompareOp::Ge),
            _ => None,
        };
        if let Some(op) = op {
            self.next();
            let right = self.parse_primary(depth + 1)?;
            return Ok(Expr::Compare {
                op,
                left: Box::new(left),
                right: Box::new(right),
            });
        }
        Ok(left)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<Expr, ExprError> {
        Self::check_depth(depth)?;
        let Some(tok) = self.next() else {
            return Err(ExprError::ParseError {
                offset: self.tokens.last().map(|t| t.offset).unwrap_or(0),
                message: "unexpected end of expression".to_string(),
            });
        };

        match tok.kind {
            TokenKind::LParen => {
                let inner = self.parse_or(depth + 1)?;
                match self.next() {
                    Some(Token {
                        kind: TokenKind::RParen,
                        ..
                    }) => Ok(inner),
                    Some(other) => Err(ExprError::ParseError {
                        offset: other.offset,
                        message: "expected closing ')'".to_string(),
                    }),
                    None => Err(ExprError::ParseError {
                        offset: tok.offset,
                        message: "unclosed '('".to_string(),
                    }),
                }
            }
            TokenKind::Exists => {
                match self.next() {
                    Some(Token {
                        kind: TokenKind::LParen,
                        ..
                    }) => {}
                    _ => {
                        return Err(ExprError::ParseError {
                            offset: tok.offset,
                            message: "expected '(' after 'exists'".to_string(),
                        });
                    }
                }
                let path = match self.next() {
                    Some(Token {
                        kind: TokenKind::Path(p),
                        ..
                    }) => p,
                    Some(other) => {
                        return Err(ExprError::ParseError {
                            offset: other.offset,
                            message: "exists(...) requires a context path argument".to_string(),
                        });
                    }
                    None => {
                        return Err(ExprError::ParseError {
                            offset: tok.offset,
                            message: "unexpected end inside exists(...)".to_string(),
                        });
                    }
                };
                match self.next() {
                    Some(Token {
                        kind: TokenKind::RParen,
                        ..
                    }) => Ok(Expr::Exists(path)),
                    _ => Err(ExprError::ParseError {
                        offset: tok.offset,
                        message: "expected ')' after exists(path)".to_string(),
                    }),
                }
            }
            TokenKind::Path(p) => Ok(Expr::Path(p)),
            TokenKind::Bool(b) => Ok(Expr::Literal(Value::Bool(b))),
            TokenKind::Null => Ok(Expr::Literal(Value::Null)),
            TokenKind::Int(n) => Ok(Expr::Literal(Value::Number(n.into()))),
            TokenKind::Float(f) => {
                let num = serde_json::Number::from_f64(f).ok_or_else(|| ExprError::ParseError {
                    offset: tok.offset,
                    message: "non-finite float literal is not allowed".to_string(),
                })?;
                Ok(Expr::Literal(Value::Number(num)))
            }
            TokenKind::Str(s) => Ok(Expr::Literal(Value::String(s))),
            other => Err(ExprError::ParseError {
                offset: tok.offset,
                message: format!("unexpected token {other:?}"),
            }),
        }
    }
}

fn bump_op(ops: &mut usize) -> Result<(), ExprError> {
    *ops += 1;
    if *ops > MAX_EXPR_OPS {
        Err(ExprError::OpBudgetExceeded { max: MAX_EXPR_OPS })
    } else {
        Ok(())
    }
}

fn eval_expr(expr: &Expr, ctx: &EvalContext, ops: &mut usize) -> Result<Value, ExprError> {
    bump_op(ops)?;
    match expr {
        Expr::Literal(v) => Ok(v.clone()),
        Expr::Path(path) => ctx
            .lookup_path(path)
            .cloned()
            .ok_or_else(|| ExprError::MissingPath { path: path.clone() }),
        Expr::Exists(path) => Ok(Value::Bool(ctx.lookup_path(path).is_some())),
        Expr::Not(inner) => {
            let v = eval_expr(inner, ctx, ops)?;
            match v {
                Value::Bool(b) => Ok(Value::Bool(!b)),
                other => Err(ExprError::TypeMismatch {
                    op: "not".to_string(),
                    message: format!("expected bool, got {}", value_type_name(&other)),
                }),
            }
        }
        Expr::And(left, right) => {
            let lv = eval_expr(left, ctx, ops)?;
            let lb = match lv {
                Value::Bool(b) => b,
                other => {
                    return Err(ExprError::TypeMismatch {
                        op: "and".to_string(),
                        message: format!(
                            "left operand expected bool, got {}",
                            value_type_name(&other)
                        ),
                    });
                }
            };
            if !lb {
                return Ok(Value::Bool(false));
            }
            let rv = eval_expr(right, ctx, ops)?;
            match rv {
                Value::Bool(rb) => Ok(Value::Bool(rb)),
                other => Err(ExprError::TypeMismatch {
                    op: "and".to_string(),
                    message: format!(
                        "right operand expected bool, got {}",
                        value_type_name(&other)
                    ),
                }),
            }
        }
        Expr::Or(left, right) => {
            let lv = eval_expr(left, ctx, ops)?;
            let lb = match lv {
                Value::Bool(b) => b,
                other => {
                    return Err(ExprError::TypeMismatch {
                        op: "or".to_string(),
                        message: format!(
                            "left operand expected bool, got {}",
                            value_type_name(&other)
                        ),
                    });
                }
            };
            if lb {
                return Ok(Value::Bool(true));
            }
            let rv = eval_expr(right, ctx, ops)?;
            match rv {
                Value::Bool(rb) => Ok(Value::Bool(rb)),
                other => Err(ExprError::TypeMismatch {
                    op: "or".to_string(),
                    message: format!(
                        "right operand expected bool, got {}",
                        value_type_name(&other)
                    ),
                }),
            }
        }
        Expr::Compare { op, left, right } => {
            let lv = eval_expr(left, ctx, ops)?;
            let rv = eval_expr(right, ctx, ops)?;
            compare_values(*op, &lv, &rv).map(Value::Bool)
        }
    }
}

fn compare_values(op: CompareOp, left: &Value, right: &Value) -> Result<bool, ExprError> {
    match op {
        CompareOp::Eq | CompareOp::Ne => {
            let eq = match (left, right) {
                (Value::Null, Value::Null) => true,
                (Value::Null, _) | (_, Value::Null) => false,
                (Value::Bool(a), Value::Bool(b)) => a == b,
                (Value::String(a), Value::String(b)) => a == b,
                (Value::Number(a), Value::Number(b)) => match (a.as_i64(), b.as_i64()) {
                    (Some(x), Some(y)) => x == y,
                    _ => match (a.as_f64(), b.as_f64()) {
                        (Some(x), Some(y)) => x == y,
                        _ => false,
                    },
                },
                _ => {
                    return Err(ExprError::TypeMismatch {
                        op: op.as_str().to_string(),
                        message: format!(
                            "cannot compare {} with {} without explicit conversion",
                            value_type_name(left),
                            value_type_name(right)
                        ),
                    });
                }
            };
            Ok(if op == CompareOp::Eq { eq } else { !eq })
        }
        CompareOp::Lt | CompareOp::Le | CompareOp::Gt | CompareOp::Ge => match (left, right) {
            (Value::Number(a), Value::Number(b)) => {
                let ord = match (a.as_i64(), b.as_i64()) {
                    (Some(x), Some(y)) => x.cmp(&y),
                    _ => {
                        let x = a.as_f64().ok_or_else(|| ExprError::TypeMismatch {
                            op: op.as_str().to_string(),
                            message: "non-finite left number".to_string(),
                        })?;
                        let y = b.as_f64().ok_or_else(|| ExprError::TypeMismatch {
                            op: op.as_str().to_string(),
                            message: "non-finite right number".to_string(),
                        })?;
                        x.partial_cmp(&y).ok_or_else(|| ExprError::TypeMismatch {
                            op: op.as_str().to_string(),
                            message: "unordered float comparison".to_string(),
                        })?
                    }
                };
                Ok(match op {
                    CompareOp::Lt => ord.is_lt(),
                    CompareOp::Le => ord.is_le(),
                    CompareOp::Gt => ord.is_gt(),
                    CompareOp::Ge => ord.is_ge(),
                    _ => unreachable!(),
                })
            }
            (Value::String(a), Value::String(b)) => {
                let ord = a.cmp(b);
                Ok(match op {
                    CompareOp::Lt => ord.is_lt(),
                    CompareOp::Le => ord.is_le(),
                    CompareOp::Gt => ord.is_gt(),
                    CompareOp::Ge => ord.is_ge(),
                    _ => unreachable!(),
                })
            }
            _ => Err(ExprError::TypeMismatch {
                op: op.as_str().to_string(),
                message: format!(
                    "ordered comparison requires matching numbers or strings, got {} and {}",
                    value_type_name(left),
                    value_type_name(right)
                ),
            }),
        },
    }
}

fn value_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}
