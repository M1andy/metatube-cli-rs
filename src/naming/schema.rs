//! 构建脚本与运行时共享的规则格式。
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
#[serde(untagged)]
pub enum Value {
    Flag(bool),
    Text(String),
    Number(u64),
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Capture {
    Integer,
    Uppercase,
    Text,
}

#[derive(Serialize, Deserialize)]
pub struct Rule {
    pub name: String,
    pub pattern: String,
    pub consume: bool,
    pub set: BTreeMap<String, Value>,
    pub capture: BTreeMap<String, Capture>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Templates {
    pub directory: String,
    pub filename: String,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Component {
    Switch {
        field: String,
        true_value: String,
        false_value: String,
    },
    Format {
        field: String,
        format: String,
        #[serde(default)]
        empty: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub output: Templates,
    pub components: BTreeMap<String, Component>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Series {
    pub name: String,
    pub pattern: String,
    pub number: String,
    pub directory: String,
    pub rules: Vec<Rule>,
}

#[derive(Serialize, Deserialize)]
pub struct Rules {
    pub input: Vec<Rule>,
    pub series: Vec<Series>,
    pub profile: Profile,
}
