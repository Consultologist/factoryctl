//! `FakeGh`: scripted answers and a call log, for tests. Never touches the network.

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::Value;

use super::{Gh, GhError, Method};

type Answer = Result<Value, GhError>;
type Call = (Method, String, Vec<(String, String)>);

#[derive(Default)]
pub struct FakeGh {
    /// Per (method, full path with query): the answers in order.
    scripts: HashMap<(&'static str, String), Vec<Answer>>,
    log: RefCell<Vec<Call>>,
    served: RefCell<HashMap<(&'static str, String), usize>>,
}

impl FakeGh {
    pub fn new() -> FakeGh {
        FakeGh::default()
    }

    /// Scripts an answer. The same path may be scripted again: answers are served in order and
    /// the last one repeats.
    pub fn on(&mut self, method: Method, path: &str, answer: Answer) -> &mut Self {
        self.scripts
            .entry((method.as_str(), path.to_string()))
            .or_default()
            .push(answer);
        self
    }

    /// Every call made so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.log.borrow().clone()
    }
}

impl Gh for FakeGh {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Answer {
        self.log.borrow_mut().push((
            method,
            path.to_string(),
            fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        ));
        let key = (method.as_str(), path.to_string());
        let Some(answers) = self.scripts.get(&key) else {
            return Err(GhError {
                status: Some(404),
                message: format!("FakeGh: no answer for {} {path}", method.as_str()),
            });
        };
        let mut served = self.served.borrow_mut();
        let n = served.entry(key).or_insert(0);
        let answer = answers[(*n).min(answers.len() - 1)].clone();
        *n += 1;
        answer
    }
}
