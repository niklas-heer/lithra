//! Parse Nix expressions as data. Nothing here evaluates, imports or fetches.

use std::rc::Rc;

const MAX_DEPTH: usize = 128;
/// Longest run of arguments or operators at one level.
const MAX_CHAIN: usize = 64;

/// A syntax node with its character range in the source.
pub struct Expr {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

pub enum Kind {
    Ident(String),
    /// An `inherit` in a recursive scope refers to the enclosing scope.
    Outer(String),
    /// None when the string contains an interpolation.
    Str(Option<String>),
    Path(String),
    Other,
    List(Vec<Expr>),
    Set(bool, Vec<Binding>),
    Select(Rc<Expr>, Vec<Attr>),
    Apply(Box<Expr>, Box<Expr>),
    Lambda(Vec<String>, Box<Expr>),
    Let(Vec<Binding>, Box<Expr>),
    With(Box<Expr>, Box<Expr>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
}

pub struct Binding {
    pub path: Vec<Attr>,
    pub value: Expr,
}

/// None stands for a computed attribute name.
pub type Attr = Option<String>;

/// Binary operators in lookup order, with their strength and right associativity.
const OPERATORS: &[(&str, u8, bool)] = &[
    ("->", 1, true),
    ("||", 2, false),
    ("&&", 3, false),
    ("==", 4, false),
    ("!=", 4, false),
    ("<=", 5, false),
    (">=", 5, false),
    ("//", 6, true),
    ("++", 10, true),
    ("<", 5, false),
    (">", 5, false),
    ("+", 8, false),
    ("-", 8, false),
    ("*", 9, false),
    ("/", 9, false),
];
const NOT: u8 = 7;
const NEGATE: u8 = 11;
const KEYWORDS: &[&str] = &[
    "if", "then", "else", "assert", "with", "let", "in", "rec", "inherit",
];

type Parsed<T> = Result<T, String>;

/// Parse a complete Nix file.
///
/// # Errors
/// Reports the line of the first construct outside the supported grammar.
pub fn parse(source: &[char]) -> Parsed<Expr> {
    let mut parser = Parser {
        text: source,
        pos: 0,
        depth: 0,
    };
    let expr = parser.expr()?;
    parser.space()?;
    if parser.peek().is_some() {
        return Err(parser.error("unexpected text"));
    }
    Ok(expr)
}

/// The one-based line for a character position.
pub fn line(source: &[char], position: usize) -> usize {
    source
        .iter()
        .take(position)
        .filter(|c| **c == '\n')
        .count()
        .saturating_add(1)
}

const fn ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

const fn ident_part(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '\'')
}

const fn path_part(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '/')
}

struct Parser<'a> {
    text: &'a [char],
    pos: usize,
    depth: usize,
}

impl Parser<'_> {
    fn error(&self, message: &str) -> String {
        format!("line {}: {message}", line(self.text, self.pos))
    }

    fn at(&self, offset: usize) -> Option<char> {
        self.text.get(self.pos.saturating_add(offset)).copied()
    }

    fn peek(&self) -> Option<char> {
        self.at(0)
    }

    const fn skip(&mut self, count: usize) {
        self.pos = self.pos.saturating_add(count);
    }

    fn starts(&self, token: &str) -> bool {
        token
            .chars()
            .enumerate()
            .all(|(offset, c)| self.at(offset) == Some(c))
    }

    fn space(&mut self) -> Parsed<()> {
        loop {
            if self.peek().is_some_and(char::is_whitespace) {
                self.skip(1);
            } else if self.peek() == Some('#') {
                while self.peek().is_some_and(|c| c != '\n') {
                    self.skip(1);
                }
            } else if self.starts("/*") {
                self.skip(2);
                while !self.starts("*/") {
                    if self.peek().is_none() {
                        return Err(self.error("unterminated comment"));
                    }
                    self.skip(1);
                }
                self.skip(2);
            } else {
                return Ok(());
            }
        }
    }

    fn eat(&mut self, token: &str) -> Parsed<bool> {
        self.space()?;
        let found = self.starts(token);
        if found {
            self.skip(token.chars().count());
        }
        Ok(found)
    }

    fn expect(&mut self, token: &str) -> Parsed<()> {
        if self.eat(token)? {
            return Ok(());
        }
        Err(self.error(&format!("expected {token:?}")))
    }

    fn word(&self) -> Option<String> {
        if !self.peek().is_some_and(ident_start) {
            return None;
        }
        let rest = self.text.get(self.pos..)?;
        Some(rest.iter().take_while(|c| ident_part(**c)).collect())
    }

    fn keyword(&mut self, keyword: &str) -> Parsed<bool> {
        self.space()?;
        let found = self.word().is_some_and(|word| word == keyword);
        if found {
            self.skip(keyword.len());
        }
        Ok(found)
    }

    fn require(&mut self, keyword: &str) -> Parsed<()> {
        if self.keyword(keyword)? {
            return Ok(());
        }
        Err(self.error(&format!("expected {keyword}")))
    }

    fn ident(&mut self) -> Parsed<Option<String>> {
        self.space()?;
        let word = self.word().filter(|w| !KEYWORDS.contains(&w.as_str()));
        if let Some(word) = &word {
            self.skip(word.len());
        }
        Ok(word)
    }

    const fn node(&self, start: usize, kind: Kind) -> Expr {
        Expr {
            kind,
            start,
            end: self.pos,
        }
    }

    /// Every recursive route passes through here, so hostile nesting cannot exhaust the stack.
    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.depth >= MAX_DEPTH {
            return Err(self.error("expression is nested too deeply"));
        }
        self.depth = self.depth.saturating_add(1);
        let result = parse(self);
        self.depth = self.depth.saturating_sub(1);
        result
    }

    fn expr(&mut self) -> Parsed<Expr> {
        self.nested(Self::expression)
    }

    fn boxed(&mut self) -> Parsed<Box<Expr>> {
        self.expr().map(Box::new)
    }

    fn expression(&mut self) -> Parsed<Expr> {
        self.space()?;
        let start = self.pos;
        if self.keyword("let")? {
            let bindings = self.bindings("in", true)?;
            let body = self.boxed()?;
            return Ok(self.node(start, Kind::Let(bindings, body)));
        }
        if self.keyword("with")? {
            let scope = self.boxed()?;
            self.expect(";")?;
            let body = self.boxed()?;
            return Ok(self.node(start, Kind::With(scope, body)));
        }
        if self.keyword("assert")? {
            self.expr()?;
            self.expect(";")?;
            return self.expr();
        }
        if self.keyword("if")? {
            let condition = self.boxed()?;
            self.require("then")?;
            let yes = self.boxed()?;
            self.require("else")?;
            let no = self.boxed()?;
            return Ok(self.node(start, Kind::If(condition, yes, no)));
        }
        if let Some(params) = self.parameters()? {
            let body = self.boxed()?;
            return Ok(self.node(start, Kind::Lambda(params, body)));
        }
        self.pos = start;
        self.binary(0)
    }

    /// Return None without judging the input if this is not a function head.
    fn parameters(&mut self) -> Parsed<Option<Vec<String>>> {
        let mut names = Vec::new();
        if let Some(name) = self.ident()? {
            names.push(name);
            if self.starts("://") {
                return Ok(None);
            }
            if self.eat(":")? {
                return Ok(Some(names));
            }
            if !self.eat("@")? {
                return Ok(None);
            }
        }
        if !self.eat("{")? {
            return Ok(None);
        }
        while !self.eat("}")? {
            if !self.eat("...")? {
                let Some(name) = self.ident()? else {
                    return Ok(None);
                };
                names.push(name);
                if self.eat("?")? {
                    self.expr()?;
                }
            }
            if !self.eat(",")? {
                if self.eat("}")? {
                    break;
                }
                return Ok(None);
            }
        }
        if self.eat("@")? {
            match self.ident()? {
                Some(name) => names.push(name),
                None => return Ok(None),
            }
        }
        Ok(self.eat(":")?.then_some(names))
    }

    fn binary(&mut self, minimum: u8) -> Parsed<Expr> {
        self.nested(|parser| parser.operators(minimum))
    }

    fn operators(&mut self, minimum: u8) -> Parsed<Expr> {
        self.space()?;
        let start = self.pos;
        let mut left = if self.eat("!")? {
            let value = self.binary(NOT)?;
            self.node(start, Kind::Not(Box::new(value)))
        } else if self.peek() == Some('-') {
            self.skip(1);
            self.binary(NEGATE)?;
            self.node(start, Kind::Other)
        } else {
            self.application()?
        };
        for _ in 0..MAX_CHAIN {
            self.space()?;
            if self.peek() == Some('?') {
                self.skip(1);
                self.attributes()?;
                left = self.node(start, Kind::Other);
                continue;
            }
            let found = OPERATORS.iter().find(|(token, ..)| self.starts(token));
            let Some((token, strength, right)) = found.filter(|op| op.1 >= minimum) else {
                return Ok(left);
            };
            self.skip(token.len());
            let next = if *right {
                *strength
            } else {
                strength.saturating_add(1)
            };
            let value = self.binary(next)?;
            let kind = Kind::Binary(token, Box::new(left), Box::new(value));
            left = self.node(start, kind);
        }
        Err(self.error("expression has too many operators"))
    }

    fn application(&mut self) -> Parsed<Expr> {
        let start = self.pos;
        let mut function = self.select()?;
        for _ in 0..MAX_CHAIN {
            self.space()?;
            if !self.operand() {
                return Ok(function);
            }
            let argument = self.select()?;
            let kind = Kind::Apply(Box::new(function), Box::new(argument));
            function = self.node(start, kind);
        }
        Err(self.error("function has too many arguments"))
    }

    fn operand(&self) -> bool {
        match self.peek() {
            Some('"' | '(' | '[' | '{') => true,
            Some('\'') => self.at(1) == Some('\''),
            Some('.') => self.starts("./") || self.starts("../"),
            Some('~') => self.at(1) == Some('/'),
            Some('/') => self.at(1).is_some_and(|c| c != '/' && path_part(c)),
            Some('<') => self.lookup_path().is_some(),
            Some(c) if c.is_ascii_digit() => true,
            _ => self
                .word()
                .is_some_and(|w| w == "rec" || !KEYWORDS.contains(&w.as_str())),
        }
    }

    fn lookup_path(&self) -> Option<String> {
        let rest = self.text.get(self.pos.saturating_add(1)..)?;
        let name: String = rest.iter().take_while(|c| path_part(**c)).collect();
        (!name.is_empty() && rest.get(name.len()) == Some(&'>')).then_some(name)
    }

    fn select(&mut self) -> Parsed<Expr> {
        self.space()?;
        let start = self.pos;
        let base = self.primary()?;
        if !self.dot()? {
            return Ok(base);
        }
        let attributes = self.attributes()?;
        let value = self.node(start, Kind::Select(Rc::new(base), attributes));
        // A default does not matter when the selected package is known by name.
        if self.keyword("or")? {
            self.nested(Self::select)?;
        }
        Ok(value)
    }

    /// Consume a selection dot. A dot can also start a path argument such as `f x.y ./z`.
    fn dot(&mut self) -> Parsed<bool> {
        self.space()?;
        if self.starts("./") || self.starts("../") {
            return Ok(false);
        }
        self.eat(".")
    }

    fn attributes(&mut self) -> Parsed<Vec<Attr>> {
        let mut path = vec![self.attribute()?];
        while self.dot()? {
            path.push(self.attribute()?);
        }
        Ok(path)
    }

    fn attribute(&mut self) -> Parsed<Attr> {
        self.space()?;
        if self.starts("${") {
            self.skip(2);
            self.expr()?;
            self.expect("}")?;
            return Ok(None);
        }
        if self.peek() == Some('"') {
            return self.string();
        }
        let name = self.ident()?;
        if name.is_none() {
            return Err(self.error("expected an attribute name"));
        }
        Ok(name)
    }

    fn primary(&mut self) -> Parsed<Expr> {
        let start = self.pos;
        match self.peek() {
            Some('(') => {
                self.skip(1);
                let value = self.expr()?;
                self.expect(")")?;
                return Ok(value);
            }
            Some('[') => {
                self.skip(1);
                let mut items = Vec::new();
                while !self.eat("]")? {
                    if !self.operand() {
                        return Err(self.error("expected a list item"));
                    }
                    items.push(self.nested(Self::select)?);
                }
                return Ok(self.node(start, Kind::List(items)));
            }
            Some('{') => {
                self.skip(1);
                let bindings = self.bindings("}", false)?;
                return Ok(self.node(start, Kind::Set(false, bindings)));
            }
            Some('"') => {
                let value = self.string()?;
                return Ok(self.node(start, Kind::Str(value)));
            }
            Some('\'') if self.at(1) == Some('\'') => {
                let value = self.indented()?;
                return Ok(self.node(start, Kind::Str(value)));
            }
            Some('<') => {
                if let Some(name) = self.lookup_path() {
                    self.skip(name.len().saturating_add(2));
                    return Ok(self.node(start, Kind::Path(format!("<{name}>"))));
                }
            }
            Some('.' | '/' | '~') => return self.path(),
            Some(c) if c.is_ascii_digit() => {
                while self
                    .peek()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '.')
                {
                    self.skip(1);
                }
                return Ok(self.node(start, Kind::Other));
            }
            _ => {}
        }
        if self.keyword("rec")? {
            self.expect("{")?;
            let bindings = self.bindings("}", true)?;
            return Ok(self.node(start, Kind::Set(true, bindings)));
        }
        let Some(name) = self.ident()? else {
            return Err(self.error("expected an expression"));
        };
        if self.starts("://") {
            while self
                .peek()
                .is_some_and(|c| !c.is_whitespace() && !matches!(c, ';' | ')' | ']' | '}'))
            {
                self.skip(1);
            }
            return Ok(self.node(start, Kind::Other));
        }
        Ok(self.node(start, Kind::Ident(name)))
    }

    fn path(&mut self) -> Parsed<Expr> {
        let start = self.pos;
        let mut text = String::new();
        loop {
            if self.starts("${") {
                self.skip(2);
                self.expr()?;
                self.expect("}")?;
                text.push_str("${...}");
            } else if let Some(c) = self.peek().filter(|c| path_part(*c) || *c == '~') {
                text.push(c);
                self.skip(1);
            } else {
                break;
            }
        }
        if !text.contains('/') {
            return Err(self.error("expected an expression"));
        }
        Ok(self.node(start, Kind::Path(text)))
    }

    /// Read bindings through the closing token. A recursive scope names its parent in inherit.
    fn bindings(&mut self, close: &str, recursive: bool) -> Parsed<Vec<Binding>> {
        let mut bindings = Vec::new();
        loop {
            let closed = if close == "in" {
                self.keyword(close)?
            } else {
                self.eat(close)?
            };
            if closed {
                return Ok(bindings);
            }
            if self.keyword("inherit")? {
                self.inherit(recursive, &mut bindings)?;
                continue;
            }
            let path = self.attributes()?;
            self.expect("=")?;
            let value = self.expr()?;
            self.expect(";")?;
            bindings.push(Binding { path, value });
        }
    }

    fn inherit(&mut self, recursive: bool, bindings: &mut Vec<Binding>) -> Parsed<()> {
        let source = if self.eat("(")? {
            let value = Rc::new(self.expr()?);
            self.expect(")")?;
            Some(value)
        } else {
            None
        };
        while !self.eat(";")? {
            self.space()?;
            let start = self.pos;
            let name = self.attribute()?;
            let Some(name) = name else { continue };
            let kind = match &source {
                Some(value) => Kind::Select(Rc::clone(value), vec![Some(name.clone())]),
                None if recursive => Kind::Outer(name.clone()),
                None => Kind::Ident(name.clone()),
            };
            let value = self.node(start, kind);
            bindings.push(Binding {
                path: vec![Some(name)],
                value,
            });
        }
        Ok(())
    }

    fn string(&mut self) -> Parsed<Option<String>> {
        self.skip(1);
        let mut text = String::new();
        let mut literal = true;
        loop {
            match self.peek() {
                None => return Err(self.error("unterminated string")),
                Some('"') => {
                    self.skip(1);
                    return Ok(literal.then_some(text));
                }
                Some('\\') => {
                    text.push(self.escape(1)?);
                }
                Some('$') if self.at(1) == Some('$') => {
                    text.push_str("$$");
                    self.skip(2);
                }
                Some('$') if self.at(1) == Some('{') => {
                    self.interpolation()?;
                    literal = false;
                }
                Some(c) => {
                    text.push(c);
                    self.skip(1);
                }
            }
        }
    }

    fn interpolation(&mut self) -> Parsed<()> {
        self.skip(2);
        self.expr()?;
        self.expect("}")
    }

    fn escape(&mut self, prefix: usize) -> Parsed<char> {
        self.skip(prefix);
        let value = match self.peek() {
            None => return Err(self.error("unterminated escape")),
            Some('n') => '\n',
            Some('r') => '\r',
            Some('t') => '\t',
            Some(c) => c,
        };
        self.skip(1);
        Ok(value)
    }

    /// Read a `''` string. Escaped characters never count as indentation or line breaks.
    fn indented(&mut self) -> Parsed<Option<String>> {
        self.skip(2);
        let mut text = Vec::new();
        let mut literal = true;
        loop {
            if self.starts("'''") {
                text.extend([('\'', true), ('\'', true)]);
                self.skip(3);
            } else if self.starts("''$") {
                text.push(('$', true));
                self.skip(3);
            } else if self.starts("''\\") {
                text.push((self.escape(3)?, true));
            } else if self.starts("''") {
                self.skip(2);
                return Ok(literal.then(|| unindent(&text)));
            } else if self.starts("$$") {
                text.extend([('$', false), ('$', false)]);
                self.skip(2);
            } else if self.starts("${") {
                self.interpolation()?;
                literal = false;
            } else if let Some(c) = self.peek() {
                text.push((c, false));
                self.skip(1);
            } else {
                return Err(self.error("unterminated string"));
            }
        }
    }
}

/// Remove common leading spaces and an empty first line, as Nix does.
fn unindent(text: &[(char, bool)]) -> String {
    let blank = |line: &[(char, bool)]| line.iter().all(|c| *c == (' ', false));
    let indent = |line: &[(char, bool)]| line.iter().take_while(|c| **c == (' ', false)).count();
    let lines: Vec<_> = text.split(|c| *c == ('\n', false)).collect();
    let margin = lines
        .iter()
        .filter(|line| !blank(line))
        .map(|line| indent(line))
        .min()
        .unwrap_or(0);
    let last = lines.len().saturating_sub(1);
    let mut result = String::new();
    for (number, line) in lines.iter().enumerate() {
        if number == 0 && last > 0 && blank(line) {
            continue;
        }
        if number != last || !blank(line) {
            result.extend(line.iter().skip(margin).map(|(c, _)| c));
        }
        if number != last {
            result.push('\n');
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{Kind, parse};

    fn text(source: &str) -> Option<String> {
        let chars: Vec<char> = source.chars().collect();
        match parse(&chars).unwrap().kind {
            Kind::Str(value) => value,
            _ => panic!("expected a string"),
        }
    }

    #[test]
    fn strings_follow_nix_escapes_and_indentation() {
        assert_eq!(text(r#""a\n\"\${b}""#).unwrap(), "a\n\"${b}");
        assert_eq!(text(r#""${a}""#), None);
        assert_eq!(
            text("''\n    one\n      two ''${x} '''y'''\n\n    three\n  ''").unwrap(),
            "one\n  two ${x} ''y''\n\nthree\n"
        );
        assert_eq!(text("''a ${b}''"), None);
    }

    #[test]
    fn accepts_common_syntax_and_rejects_hostile_nesting() {
        for source in [
            "{ a, b ? 1, ... }@args: rec { x.\"y z\".${b} = a; inherit (args) c d; }",
            "x@{ pkgs ? import <nixpkgs> {} }: with pkgs; if a.b ./c -> !b then [ (-1) ./a ../b/${c}.nix ] else c.d or e",
            "let a = 1.5e3; /* block */ in a // { } == b && c ? d.e || x.y ++ z # end",
            "assert a != b; { url = https://example.org/x; }",
        ] {
            let chars: Vec<char> = source.chars().collect();
            parse(&chars).unwrap();
        }
        for source in [
            "(".repeat(100_000),
            "[".repeat(100_000),
            "a ".repeat(100_000),
        ] {
            let chars: Vec<char> = source.chars().collect();
            assert!(parse(&chars).is_err());
        }
        assert!(parse(&['{', '\n', '=']).err().unwrap().contains("line 2"));
    }
}
