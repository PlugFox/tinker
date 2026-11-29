//! Run domain command fixtures and check the contract shared by tinker frontends.

mod contract;
mod fixture;
pub mod slow;

pub use contract::contract;
pub use fixture::{FileContent, Outcome, assert_fix_idempotent, cli, json, snapshot_name};

use tinker_core::{GROUPS, Registry, builtin};

/// Register the built-ins and the commands supplied by the crate under test.
#[must_use]
pub fn registry(register: fn(&mut Registry)) -> Registry {
    let mut registry = Registry::new(GROUPS);
    builtin::register(&mut registry);
    register(&mut registry);
    registry
}

fn words(line: &str) -> Result<Vec<String>, &'static str> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut started = false;
    for char in line.chars() {
        match char {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if quoted {
        return Err("unclosed double quote");
    }
    if started {
        words.push(word);
    }
    Ok(words)
}
