//! A deliberately limited JavaScript-shaped language compiled to Hearth bytecode.
//! Unsupported syntax is rejected; this is not a general JavaScript runtime.
use crate::Instruction;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const MAX_SOURCE: usize = 256 * 1024;
const MAX_TOKENS: usize = 32 * 1024;
const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Word(String),
    Literal(Value),
    Symbol(char),
    Arrow,
    StrictEq,
}

fn single_quoted_string(source: &str, start: usize) -> Result<(String, usize), String> {
    let bytes = source.as_bytes();
    let mut json = vec![b'"'];
    let mut cursor = start + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'\'' => {
                json.push(b'"');
                let value = serde_json::from_slice(&json)
                    .map_err(|_| format!("invalid string at byte {start}"))?;
                return Ok((value, cursor + 1));
            }
            b'\\' if bytes.get(cursor + 1) == Some(&b'\'') => {
                json.push(b'\'');
                cursor += 2;
            }
            b'\\' if cursor + 1 < bytes.len() => {
                json.extend_from_slice(&bytes[cursor..cursor + 2]);
                cursor += 2;
            }
            b'"' => {
                json.extend_from_slice(b"\\\"");
                cursor += 1;
            }
            byte => {
                json.push(byte);
                cursor += 1;
            }
        }
    }
    Err(format!("invalid string at byte {start}"))
}

fn lex(source: &str) -> Result<Vec<Token>, String> {
    if source.len() > MAX_SOURCE {
        return Err("script exceeds size limit".into());
    }
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if tokens.len() == MAX_TOKENS {
            return Err("script has too many tokens".into());
        }
        let start = i;
        let token = if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' || bytes[i] == b'$' {
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
            {
                i += 1;
            }
            match &source[start..i] {
                "true" => Token::Literal(Value::Bool(true)),
                "false" => Token::Literal(Value::Bool(false)),
                "null" => Token::Literal(Value::Null),
                word => Token::Word(word.into()),
            }
        } else if bytes[i] == b'\'' {
            let (value, end) = single_quoted_string(source, start)?;
            i = end;
            Token::Literal(Value::String(value))
        } else if bytes[i] == b'"' {
            i += 1;
            let mut escaped = false;
            while i < bytes.len() {
                let byte = bytes[i];
                i += 1;
                if escaped {
                    escaped = false;
                } else if byte == b'\\' {
                    escaped = true;
                } else if byte == b'"' {
                    break;
                }
            }
            let value = serde_json::from_str::<String>(&source[start..i])
                .map_err(|_| format!("invalid string at byte {start}"))?;
            Token::Literal(Value::String(value))
        } else if bytes[i].is_ascii_digit() || bytes[i] == b'-' {
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_digit()
                    || matches!(bytes[i], b'.' | b'e' | b'E' | b'+' | b'-'))
            {
                i += 1;
            }
            let value = serde_json::from_str::<Value>(&source[start..i])
                .map_err(|_| format!("invalid number at byte {start}"))?;
            if !value.is_number() {
                return Err(format!("invalid number at byte {start}"));
            }
            Token::Literal(value)
        } else if bytes[i..].starts_with(b"=>") {
            i += 2;
            Token::Arrow
        } else if bytes[i..].starts_with(b"===") {
            i += 3;
            Token::StrictEq
        } else if b"(){}[];:,.=".contains(&bytes[i]) {
            i += 1;
            Token::Symbol(bytes[start] as char)
        } else {
            return Err(format!("unsupported syntax at byte {start}"));
        };
        tokens.push(token);
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    cursor: usize,
    program: Vec<Instruction>,
    scopes: Vec<BTreeMap<String, String>>,
    initializing: BTreeSet<String>,
    next_variable: usize,
    next_iterator: usize,
    depth: usize,
}

impl Parser {
    fn error(&self, message: &str) -> String {
        format!("token {}: {message}", self.cursor + 1)
    }
    fn word_is(&self, word: &str) -> bool {
        matches!(self.tokens.get(self.cursor), Some(Token::Word(actual)) if actual == word)
    }
    fn eat_word(&mut self, word: &str) -> bool {
        if self.word_is(word) {
            self.cursor += 1;
            true
        } else {
            false
        }
    }
    fn expect_word(&mut self, word: &str) -> Result<(), String> {
        if self.eat_word(word) {
            Ok(())
        } else {
            Err(self.error(&format!("expected {word}")))
        }
    }
    fn eat(&mut self, symbol: char) -> bool {
        if self.tokens.get(self.cursor) == Some(&Token::Symbol(symbol)) {
            self.cursor += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, symbol: char) -> Result<(), String> {
        if self.eat(symbol) {
            Ok(())
        } else {
            Err(self.error(&format!("expected {symbol}")))
        }
    }
    fn expect_token(&mut self, token: Token, label: &str) -> Result<(), String> {
        if self.tokens.get(self.cursor) == Some(&token) {
            self.cursor += 1;
            Ok(())
        } else {
            Err(self.error(&format!("expected {label}")))
        }
    }
    fn unsigned_integer(&mut self) -> Result<usize, String> {
        let value = match self.tokens.get(self.cursor) {
            Some(Token::Literal(Value::Number(number))) => number.as_u64(),
            _ => None,
        };
        let value = value
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| self.error("expected unsigned integer"))?;
        self.cursor += 1;
        Ok(value)
    }
    fn identifier(&mut self) -> Result<String, String> {
        match self.tokens.get(self.cursor).cloned() {
            Some(Token::Word(name))
                if !matches!(
                    name.as_str(),
                    "const" | "let" | "for" | "of" | "if" | "else" | "return" | "await" | "tools"
                ) =>
            {
                self.cursor += 1;
                Ok(name)
            }
            _ => Err(self.error("expected identifier")),
        }
    }
    fn property(&mut self) -> Result<String, String> {
        match self.tokens.get(self.cursor).cloned() {
            Some(Token::Word(name)) | Some(Token::Literal(Value::String(name))) => {
                self.cursor += 1;
                Ok(name)
            }
            _ => Err(self.error("expected property name")),
        }
    }
    fn dot_property(&mut self) -> Result<String, String> {
        match self.tokens.get(self.cursor).cloned() {
            Some(Token::Word(name)) => {
                self.cursor += 1;
                Ok(name)
            }
            _ => Err(self.error("expected identifier after dot")),
        }
    }
    fn string_property(&mut self) -> Result<String, String> {
        match self.tokens.get(self.cursor).cloned() {
            Some(Token::Literal(Value::String(name))) => {
                self.cursor += 1;
                Ok(name)
            }
            _ => Err(self.error("expected string property")),
        }
    }
    fn declare(&mut self, name: String) -> Result<String, String> {
        let scope = self.scopes.last_mut().expect("parser always has a scope");
        if scope.contains_key(&name) {
            return Err(self.error("duplicate variable declaration"));
        }
        let binding = format!("v{}", self.next_variable);
        self.next_variable += 1;
        scope.insert(name, binding.clone());
        Ok(binding)
    }
    fn binding(&self, name: &str) -> Result<String, String> {
        let binding = self
            .scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
            .cloned()
            .ok_or_else(|| self.error("unknown variable"))?;
        if self.initializing.contains(&binding) {
            return Err(self.error("variable used before initialization"));
        }
        Ok(binding)
    }
    fn enter(&mut self) -> Result<(), String> {
        if self.depth >= MAX_DEPTH {
            return Err(self.error("script nesting limit exceeded"));
        }
        self.depth += 1;
        Ok(())
    }
    fn block(&mut self) -> Result<bool, String> {
        self.expect('{')?;
        self.scopes.push(BTreeMap::new());
        let mut returned = false;
        while !self.eat('}') {
            if self.cursor == self.tokens.len() {
                return Err(self.error("expected }"));
            }
            if returned {
                return Err(self.error("statement after return"));
            }
            returned = self.statement()?;
        }
        self.scopes.pop();
        Ok(returned)
    }
    fn statement(&mut self) -> Result<bool, String> {
        if self.eat_word("const") || self.eat_word("let") {
            let name = self.identifier()?;
            if self
                .scopes
                .iter()
                .rev()
                .skip(1)
                .any(|scope| scope.contains_key(&name))
            {
                return Err(
                    self.error("shadowing a declaration in a nested block is not supported")
                );
            }
            let binding = self.declare(name)?;
            self.initializing.insert(binding.clone());
            self.expect('=')?;
            self.expression()?;
            self.expect(';')?;
            self.initializing.remove(&binding);
            self.program.push(Instruction::Store(binding));
            Ok(false)
        } else if self.eat_word("if") {
            self.enter()?;
            self.expect('(')?;
            self.expression()?;
            if self.tokens.get(self.cursor) == Some(&Token::StrictEq) {
                self.cursor += 1;
                self.expression()?;
                self.program.push(Instruction::StrictEqual);
            }
            self.expect(')')?;
            let branch = self.program.len();
            self.program.push(Instruction::JumpIfFalse(0));
            let then_returns = self.block()?;
            let returns = if self.eat_word("else") {
                let skip_else = self.program.len();
                self.program.push(Instruction::Jump(0));
                let else_start = self.program.len();
                self.program[branch] = Instruction::JumpIfFalse(else_start);
                let else_returns = self.block()?;
                self.program[skip_else] = Instruction::Jump(self.program.len());
                then_returns && else_returns
            } else {
                self.program[branch] = Instruction::JumpIfFalse(self.program.len());
                false
            };
            self.depth -= 1;
            Ok(returns)
        } else if self.eat_word("for") {
            self.enter()?;
            self.expect('(')?;
            if !(self.eat_word("const") || self.eat_word("let")) {
                return Err(self.error("expected const or let"));
            }
            let name = self.identifier()?;
            self.scopes.push(BTreeMap::new());
            let binding = self.declare(name)?;
            self.initializing.insert(binding.clone());
            self.expect_word("of")?;
            self.expression()?;
            self.initializing.remove(&binding);
            self.expect(')')?;
            self.expect('{')?;
            let slot = self.next_iterator;
            self.next_iterator += 1;
            self.program.push(Instruction::IterStart(slot));
            let start = self.program.len();
            self.program.push(Instruction::IterNext {
                slot,
                variable: binding,
                end: 0,
            });
            let mut returned = false;
            while !self.eat('}') {
                if self.cursor == self.tokens.len() {
                    return Err(self.error("expected }"));
                }
                if returned {
                    return Err(self.error("statement after return"));
                }
                returned = self.statement()?;
            }
            self.scopes.pop();
            self.program.push(Instruction::Jump(start));
            let end = self.program.len();
            if let Instruction::IterNext { end: target, .. } = &mut self.program[start] {
                *target = end;
            }
            self.depth -= 1;
            Ok(false)
        } else if self.eat_word("return") {
            self.expression()?;
            self.expect(';')?;
            self.program.push(Instruction::Return);
            Ok(true)
        } else if self.word_is("await") {
            self.expression()?;
            self.expect(';')?;
            self.program.push(Instruction::Pop);
            Ok(false)
        } else {
            Err(self.error("unsupported statement"))
        }
    }
    fn expression(&mut self) -> Result<(), String> {
        self.enter()?;
        self.expression_inner()?;
        self.depth -= 1;
        Ok(())
    }
    fn expression_inner(&mut self) -> Result<(), String> {
        if self.eat_word("await") {
            self.expect_word("tools")?;
            let name = if self.eat('.') {
                self.dot_property()?
            } else {
                self.expect('[')?;
                let name = self.string_property()?;
                self.expect(']')?;
                name
            };
            self.expect('(')?;
            self.expression()?;
            self.expect(')')?;
            self.program.push(Instruction::Call { name, arguments: 1 });
        } else if self.eat('{') {
            let mut keys = Vec::new();
            if !self.eat('}') {
                loop {
                    let key = self.property()?;
                    if keys.contains(&key) {
                        return Err(self.error("duplicate object key"));
                    }
                    self.expect(':')?;
                    self.expression()?;
                    keys.push(key);
                    if self.eat('}') {
                        break;
                    }
                    self.expect(',')?;
                }
            }
            self.program.push(Instruction::Object(keys));
        } else if self.eat('[') {
            let mut count = 0;
            if !self.eat(']') {
                loop {
                    self.expression()?;
                    count += 1;
                    if self.eat(']') {
                        break;
                    }
                    self.expect(',')?;
                }
            }
            self.program.push(Instruction::Array(count));
        } else if self.eat('(') {
            self.expression()?;
            self.expect(')')?;
        } else {
            match self.tokens.get(self.cursor).cloned() {
                Some(Token::Literal(value)) => {
                    self.cursor += 1;
                    self.program.push(Instruction::Push(value));
                }
                Some(Token::Word(_)) => {
                    let name = self.identifier()?;
                    let binding = self.binding(&name)?;
                    self.program.push(Instruction::Load(binding));
                }
                _ => return Err(self.error("expected expression")),
            }
        }
        while self.eat('.') {
            let field = self.dot_property()?;
            if !self.eat('(') {
                self.program.push(Instruction::GetField(field));
                continue;
            }
            match field.as_str() {
                "filter" => {
                    let parenthesized = self.eat('(');
                    let argument = self.identifier()?;
                    if parenthesized {
                        self.expect(')')?;
                    }
                    self.expect_token(Token::Arrow, "=>")?;
                    if self.identifier()? != argument {
                        return Err(self.error("filter must read its own parameter"));
                    }
                    self.expect('.')?;
                    let field = self.dot_property()?;
                    self.expect_token(Token::StrictEq, "===")?;
                    let needle = match self.tokens.get(self.cursor).cloned() {
                        Some(Token::Literal(
                            value @ (Value::Bool(_) | Value::String(_) | Value::Null),
                        )) => value,
                        _ => {
                            return Err(
                                self.error("filter requires a boolean, string or null literal")
                            );
                        }
                    };
                    self.cursor += 1;
                    self.expect(')')?;
                    self.program.push(Instruction::FilterStrict {
                        field,
                        value: needle,
                    });
                }
                "slice" => {
                    if self.unsigned_integer()? != 0 {
                        return Err(self.error("only slice starting at zero is supported"));
                    }
                    self.expect(',')?;
                    let count = self.unsigned_integer()?;
                    self.expect(')')?;
                    self.program.push(Instruction::Take(count));
                }
                _ => return Err(self.error("unsupported method")),
            }
        }
        Ok(())
    }
}

pub(crate) fn parse(source: &str) -> Result<Vec<Instruction>, String> {
    let mut parser = Parser {
        tokens: lex(source)?,
        cursor: 0,
        program: Vec::new(),
        scopes: vec![BTreeMap::new()],
        initializing: BTreeSet::new(),
        next_variable: 0,
        next_iterator: 0,
        depth: 0,
    };
    let mut returned = false;
    while parser.cursor < parser.tokens.len() {
        if returned {
            return Err(parser.error("statement after return"));
        }
        returned = parser.statement()?;
    }
    if !returned {
        return Err("script must end with return".into());
    }
    Ok(parser.program)
}
