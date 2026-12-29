use super::{MAX_DEPTH, Parser, RULE_WORDS};
use crate::ast::{
    Expr, ExprKind, Ident, Operand, Operator, Path, Quantifier, Ref, Rule, RuleClause,
};
use crate::lexer::TokenKind;

impl<'s> Parser<'s> {
    pub(super) fn rule(&mut self) -> Rule {
        self.pos += 1;
        let name = self.ident("a rule name");
        let mut flags = Vec::new();
        // Flags end at the body, or at a declaration when the body is missing.
        while self.at(TokenKind::Ident) && !self.declaration_ahead() {
            flags.push(self.ident("`strict`, `exceptable` or `advice`"));
        }
        let clauses = self.braced(Self::rule_clause);
        Rule {
            name,
            flags,
            clauses,
        }
    }

    fn rule_clause(&mut self) -> Option<RuleClause> {
        let start = self.here();
        let quantifier = if self.eat_word("every") {
            Quantifier::Every
        } else if self.eat_word("no") {
            Quantifier::No
        } else {
            self.expected("`every` or `no`");
            return None;
        };
        let mut kind = Vec::new();
        while self.at(TokenKind::Ident) && !RULE_WORDS.contains(&self.text(0)) {
            kind.push(self.ident("a kind"));
        }
        if kind.is_empty() {
            self.expected("what the rule applies to, such as `operation` or `member`");
        }
        let condition = self.eat_word("where").then(|| self.expr());
        let mut requirements = Vec::new();
        while self.eat_word("must") {
            requirements.push(self.expr());
        }
        if quantifier == Quantifier::No && !requirements.is_empty() {
            self.error(
                start,
                "a `no` clause forbids what it matches; it takes `where`, not `must`",
            );
        }
        Some(RuleClause {
            quantifier,
            kind,
            condition,
            requirements,
            span: start.to(self.last_end()),
        })
    }

    fn expr(&mut self) -> Expr {
        let mut left = self.and_expr();
        while self.eat_word("or") {
            let right = self.and_expr();
            let span = left.span.to(right.span);
            left = Expr {
                kind: ExprKind::Or(Box::new(left), Box::new(right)),
                span,
            };
        }
        left
    }

    fn and_expr(&mut self) -> Expr {
        let mut left = self.not_expr();
        while self.eat_word("and") {
            let right = self.not_expr();
            let span = left.span.to(right.span);
            left = Expr {
                kind: ExprKind::And(Box::new(left), Box::new(right)),
                span,
            };
        }
        left
    }

    fn not_expr(&mut self) -> Expr {
        // Iterative, and bounded like brackets: thousands of `not`s would
        // otherwise recurse on parsing and again on dropping the tree.
        let mut starts = Vec::new();
        while self.at_word("not") {
            if starts.len() == MAX_DEPTH {
                self.error(
                    self.here(),
                    format!("more than {MAX_DEPTH} `not`s in a row"),
                );
                while self.eat_word("not") {}
                break;
            }
            starts.push(self.here());
            self.pos += 1;
        }
        let mut expr = self.atom();
        while let Some(start) = starts.pop() {
            let span = start.to(expr.span);
            expr = Expr {
                kind: ExprKind::Not(Box::new(expr)),
                span,
            };
        }
        expr
    }

    fn atom(&mut self) -> Expr {
        let start = self.here();
        if self.at(TokenKind::LParen) {
            if !self.enter() {
                self.skip_group();
                return Expr {
                    kind: ExprKind::Flag(Path {
                        head: Ref {
                            metadata: false,
                            name: Ident::missing(start),
                        },
                        rest: Vec::new(),
                        span: start,
                    }),
                    span: start.to(self.last_end()),
                };
            }
            self.pos += 1;
            let inner = self.expr();
            self.expect(TokenKind::RParen);
            self.leave();
            return Expr {
                kind: inner.kind,
                span: start.to(self.last_end()),
            };
        }
        if (self.at_word("input") || self.at_word("output")) && self.at_word_ahead(1, "has") {
            let scope = self.ident("`input` or `output`");
            self.pos += 1;
            let name = if self.eat_word("member") {
                self.ident("a member name")
            } else {
                self.expected("`member` after `input has` or `output has`");
                Ident::missing(self.here())
            };
            return Expr {
                kind: ExprKind::HasMember {
                    scope: Some(scope),
                    name,
                },
                span: start.to(self.last_end()),
            };
        }
        if self.at_word("has")
            && self.at_word_ahead(1, "member")
            && self.kind(2) == Some(TokenKind::Ident)
        {
            self.pos += 2;
            let name = self.ident("a member name");
            return Expr {
                kind: ExprKind::HasMember { scope: None, name },
                span: start.to(self.last_end()),
            };
        }
        if self.eat_word("has") {
            let kind = if self.at_word("one") && self.at_word_ahead(1, "of") {
                self.pos += 2;
                let mut refs = vec![self.reference()];
                while self.eat(TokenKind::Comma) {
                    refs.push(self.reference());
                }
                ExprKind::HasOneOf(refs)
            } else {
                ExprKind::Has(self.reference())
            };
            return Expr {
                kind,
                span: start.to(self.last_end()),
            };
        }
        if self.eat_word("addresses") {
            let resource = self.ident("a resource name");
            return Expr {
                kind: ExprKind::Addresses(resource),
                span: start.to(self.last_end()),
            };
        }
        let path = self.path();
        let op = match self.kind(0) {
            Some(TokenKind::EqEq) => Some(Operator::Eq),
            Some(TokenKind::NotEq) => Some(Operator::Ne),
            Some(TokenKind::Lt) => Some(Operator::Lt),
            Some(TokenKind::Le) => Some(Operator::Le),
            Some(TokenKind::Gt) => Some(Operator::Gt),
            Some(TokenKind::Ge) => Some(Operator::Ge),
            Some(TokenKind::Ident) => match self.text(0) {
                "in" => Some(Operator::In),
                "is" => Some(Operator::Is),
                "startsWith" => Some(Operator::StartsWith),
                "endsWith" => Some(Operator::EndsWith),
                "matches" => Some(Operator::Matches),
                "contains" => Some(Operator::Contains),
                _ => None,
            },
            _ => None,
        };
        let Some(op) = op else {
            return Expr {
                span: path.span,
                kind: ExprKind::Flag(path),
            };
        };
        self.pos += 1;
        let operand = if op == Operator::Is {
            let mut words = Vec::new();
            while self.at(TokenKind::Ident) && !RULE_WORDS.contains(&self.text(0)) {
                words.push(self.ident("a kind"));
            }
            if words.is_empty() {
                self.expected("a kind after `is`");
            }
            Operand::Words(words)
        } else {
            match self.value() {
                Some(value) => Operand::Value(value),
                None => Operand::Words(Vec::new()),
            }
        };
        Expr {
            span: start.to(self.last_end()),
            kind: ExprKind::Compare { path, op, operand },
        }
    }

    fn reference(&mut self) -> Ref {
        let metadata = self.eat(TokenKind::At);
        let name = self.ident(if metadata { "a metadata key" } else { "a name" });
        Ref { metadata, name }
    }

    fn path(&mut self) -> Path {
        let start = self.here();
        let head = if self.at(TokenKind::Ident) || self.at(TokenKind::At) {
            self.reference()
        } else {
            self.expected("a condition");
            Ref {
                metadata: false,
                name: Ident::missing(start),
            }
        };
        let mut rest = Vec::new();
        while self.at(TokenKind::Dot) && self.kind(1) == Some(TokenKind::Ident) {
            self.pos += 1;
            rest.push(self.ident("a name"));
        }
        Path {
            head,
            rest,
            span: start.to(self.last_end()),
        }
    }
}
