use http::HeaderValue;
use std::{collections::HashMap, num::NonZeroU64};

use crate::{RequestError, links::Bvid};

#[derive(Clone)]
pub struct Graph {
    pub bvid: Bvid,
    pub version: NonZeroU64,
}

pub struct Node {
    pub title: String,
    questions: Vec<Question>,
    initial_variables: Vec<(String, f64)>,
}

impl Node {
    pub fn new(title: String, questions: Vec<Question>, initial_variables: Vec<(String, f64)>) -> Self {
        Self { title, questions, initial_variables }
    }
}

pub struct Question {
    pub title: String,
    pub choices: Vec<Choice>,
    pub schedule: Schedule,
}

#[derive(Clone, Copy)]
pub enum Schedule {
    End { automatic: bool },
    Countdown { length: f64 },
    MidVideo { start: StartTime, length: Option<f64> },
}

#[derive(Clone, Copy)]
pub enum StartTime {
    Absolute(f64),
    FromEnd(f64),
}

#[derive(Clone, Copy)]
pub enum Timing {
    End { automatic: bool },
    Pause { start: f64 },
    Timed { start: f64, deadline: f64 },
}

pub struct Choice {
    pub label: String,
    pub condition: String,
    pub native_action: String,
    pub destination: Option<Destination>,
    pub visible: bool,
    pub is_default: bool,
}

#[derive(Clone, Copy)]
pub struct Destination {
    pub edge: NonZeroU64,
    pub cid: NonZeroU64,
}

#[derive(Clone, Default)]
pub struct Variables(HashMap<String, f64>);

impl Node {
    pub fn questions(&self) -> &[Question] {
        &self.questions
    }

    pub fn load_variables(&self, variables: &mut Variables) {
        for (name, value) in &self.initial_variables {
            variables.0.entry(name.clone()).or_insert(*value);
        }
    }
}

impl Question {
    pub fn timing(&self, duration: f64) -> Timing {
        match self.schedule {
            Schedule::End { automatic } => Timing::End { automatic },
            Schedule::Countdown { length } => Timing::Timed {
                start: (duration - length).max(0.),
                deadline: duration,
            },
            Schedule::MidVideo { start, length } => {
                let start = match start {
                    StartTime::Absolute(start) => start,
                    StartTime::FromEnd(offset) => duration - offset,
                }
                .clamp(0., duration);
                match length {
                    Some(length) => Timing::Timed { start, deadline: (start + length).min(duration) },
                    None => Timing::Pause { start },
                }
            }
        }
    }

    pub fn choices<'a>(&'a self, variables: &'a Variables) -> impl Iterator<Item = (usize, &'a Choice)> {
        self.choices
            .iter()
            .enumerate()
            .filter(|(_, choice)| choice.available(variables))
    }

    pub fn default_choice(&self, variables: &Variables) -> Option<usize> {
        self.choices(variables)
            .find(|(_, choice)| choice.is_default)
            .or_else(|| self.choices(variables).next())
            .map(|(index, _)| index)
    }
}

impl Choice {
    pub fn destination(&self) -> Option<Destination> {
        self.destination
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn available(&self, variables: &Variables) -> bool {
        self.destination().is_some()
            && (self.condition.trim().is_empty()
                || variables.evaluate(&self.condition).is_some_and(|value| value != 0.))
    }

    pub fn apply(&self, variables: &Variables) -> Option<Variables> {
        let mut updated = variables.clone();
        for assignment in self.native_action.split([';', '\n']).map(str::trim) {
            if assignment.is_empty() {
                continue;
            }
            let (name, expression) = assignment.split_once('=')?;
            let name = name.trim();
            if identifier_len(name) == 0 || identifier_len(name) != name.len() {
                return None;
            }
            let value = updated.evaluate(expression)?;
            updated.0.insert(name.to_owned(), value);
        }
        Some(updated)
    }
}

impl Variables {
    fn evaluate(&self, source: &str) -> Option<f64> {
        let mut parser = Expression { rest: source.trim(), variables: self };
        let value = parser.value(1, 0)?;
        parser.rest.is_empty().then_some(value)
    }
}

struct Expression<'a> {
    rest: &'a str,
    variables: &'a Variables,
}

const OPERATORS: &[(&str, u8)] = &[
    ("||", 1),
    ("&&", 1),
    ("==", 2),
    ("!=", 2),
    (">=", 2),
    ("<=", 2),
    (">", 2),
    ("<", 2),
    ("+", 3),
    ("-", 3),
    ("*", 4),
    ("/", 4),
];

impl Expression<'_> {
    fn value(&mut self, minimum: u8, depth: u8) -> Option<f64> {
        let mut left = self.atom(depth)?;
        while let Some(&(operator, priority)) =
            OPERATORS.iter().find(|(operator, _)| self.rest.starts_with(operator))
        {
            if priority < minimum {
                break;
            }
            self.advance(operator.len());
            let right = self.value(priority + 1, depth + 1)?;
            left = match operator {
                "||" => f64::from(left != 0. || right != 0.),
                "&&" => f64::from(left != 0. && right != 0.),
                "==" => f64::from(left == right),
                "!=" => f64::from(left != right),
                ">=" => f64::from(left >= right),
                "<=" => f64::from(left <= right),
                ">" => f64::from(left > right),
                "<" => f64::from(left < right),
                "+" => left + right,
                "-" => left - right,
                "*" => left * right,
                "/" => left / right,
                _ => unreachable!(),
            };
            if !left.is_finite() {
                return None;
            }
        }
        Some(left)
    }

    fn atom(&mut self, depth: u8) -> Option<f64> {
        if depth >= 64 {
            return None;
        }
        if self.take("(") {
            let value = self.value(1, depth + 1)?;
            return self.take(")").then_some(value);
        }
        if self.take("-") {
            return Some(-self.atom(depth + 1)?);
        }
        if self.take("+") {
            return self.atom(depth + 1);
        }
        if self.take("!") {
            return Some(f64::from(self.atom(depth + 1)? == 0.));
        }
        let len = identifier_len(self.rest);
        if len > 0 {
            let value = self.variables.0.get(&self.rest[..len]).copied();
            self.advance(len);
            return Some(value.unwrap_or_default());
        }
        let len = self
            .rest
            .bytes()
            .take_while(|byte| byte.is_ascii_digit() || *byte == b'.')
            .count();
        let number = self.rest[..len].parse::<f64>().ok()?;
        self.advance(len);
        number.is_finite().then_some(number)
    }

    fn take(&mut self, token: &str) -> bool {
        if self.rest.starts_with(token) {
            self.advance(token.len());
            true
        } else {
            false
        }
    }

    fn advance(&mut self, len: usize) {
        self.rest = self.rest[len..].trim_start();
    }
}

fn identifier_len(source: &str) -> usize {
    let letter = |byte: u8| byte.is_ascii_alphabetic() || matches!(byte, b'$' | b'_');
    let mut bytes = source.bytes();
    if !bytes.next().is_some_and(letter) {
        return 0;
    }
    1 + bytes.take_while(|byte| letter(*byte) || byte.is_ascii_digit()).count()
}

pub trait InteractiveVideo {
    fn interaction(
        &self,
        bvid: Bvid,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<(Graph, Node), RequestError>;

    fn interaction_node(
        &self,
        graph: &Graph,
        edge: Option<NonZeroU64>,
        cookie: Option<&HeaderValue>,
    ) -> Result<Node, RequestError>;
}
