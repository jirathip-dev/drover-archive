use serde_json::{Map, Value};

pub(crate) trait Json {
    fn at<I: serde_json::value::Index>(&self, i: I) -> &Value;
    fn put(&mut self, k: &str, v: Value) -> &mut Value;
}

impl Json for Value {
    fn at<I: serde_json::value::Index>(&self, i: I) -> &Value {
        self.get(i).unwrap_or(&Value::Null)
    }
    fn put(&mut self, k: &str, v: Value) -> &mut Value {
        if !self.is_object() {
            *self = Value::Object(Map::new());
        }
        if let Value::Object(m) = self {
            m.insert(k.into(), v);
        }
        self
    }
}
