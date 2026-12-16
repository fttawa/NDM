//! Aria2 的 JSON-RPC 子集。每个调用单独鉴权，包括批处理和 multicall 的子调用。
use serde_json::{json, Value};

pub(super) const METHODS: &[&str] = &[
    "aria2.addUri",
    "aria2.addTorrent",
    "aria2.getVersion",
    "aria2.getGlobalStat",
    "aria2.getGlobalOption",
    "aria2.tellStatus",
    "system.listMethods",
    "system.listNotifications",
    "system.multicall",
];

const MAX_CALLS: usize = 256;

pub(super) type RpcResult = Result<Value, Value>;
pub(super) type Handler = dyn Fn(&str, &[Value]) -> RpcResult + Send + Sync;

pub(super) fn error(code: i32, message: &str) -> Value {
    json!({ "code": code, "message": message })
}

pub(super) fn invalid() -> Value {
    error(-32602, "Invalid params")
}

fn response(id: &Value, result: RpcResult) -> Value {
    match result {
        Ok(value) => json!({ "jsonrpc": "2.0", "id": id, "result": value }),
        Err(err) => json!({ "jsonrpc": "2.0", "id": id, "error": err }),
    }
}

fn params(value: &Value) -> Result<&[Value], Value> {
    match value.get("params") {
        Some(Value::Array(args)) => Ok(args),
        None => Ok(&[]),
        _ => Err(invalid()),
    }
}

struct Request<'a> {
    authorized: &'a dyn Fn(&str) -> bool,
    handle: &'a Handler,
    remaining: usize,
}

impl Request<'_> {
    fn call(&mut self, method: &str, args: &[Value]) -> RpcResult {
        if self.remaining == 0 {
            return Err(error(-32602, "Too many calls"));
        }
        self.remaining -= 1;
        match method {
            "system.listMethods" => return Ok(json!(METHODS)),
            "system.listNotifications" => return Ok(json!([])),
            _ => {}
        }
        let secret = args
            .first()
            .and_then(Value::as_str)
            .and_then(|s| s.strip_prefix("token:"));
        if !secret.is_some_and(self.authorized) {
            return Err(error(1, "Unauthorized"));
        }
        if !METHODS.contains(&method) || method == "system.multicall" {
            return Err(error(-32601, "Method not found"));
        }
        (self.handle)(method, &args[1..])
    }

    fn execute(&mut self, method: &str, args: &[Value]) -> RpcResult {
        if method != "system.multicall" {
            return self.call(method, args);
        }
        // Aria2 把 token 放在每个子调用中，成功值包一层数组，失败值直接返回错误对象。
        let [Value::Array(calls)] = args else {
            return Err(invalid());
        };
        if calls.len() > self.remaining {
            return Err(error(-32602, "Too many calls"));
        }
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            let result = match (call["methodName"].as_str(), params(call)) {
                (Some(name), Ok(params)) => self.call(name, params),
                _ => Err(invalid()),
            };
            results.push(match result {
                Ok(value) => Value::Array(vec![value]),
                Err(err) => err,
            });
        }
        Ok(Value::Array(results))
    }

    fn single(&mut self, request: &Value) -> Option<Value> {
        let id = request.get("id");
        // 一些网页脚本省略了 jsonrpc 字段，仍按 2.0 返回结果。
        let method = request.get("method").and_then(Value::as_str);
        if method.is_none()
            || request.get("jsonrpc").is_some_and(|v| v != "2.0")
            || id.is_some_and(|i| !(i.is_string() || i.is_number() || i.is_null()))
        {
            return Some(response(
                &Value::Null,
                Err(error(-32600, "Invalid Request")),
            ));
        }
        let result = params(request).and_then(|args| self.execute(method.unwrap(), args));
        // 没有 id 的通知照常执行，但不能发送 JSON-RPC 响应。
        id.map(|id| response(id, result))
    }
}

pub(super) fn dispatch(
    body: &[u8],
    authorized: &dyn Fn(&str) -> bool,
    handle: &Handler,
) -> Option<Value> {
    let mut request = Request {
        authorized,
        handle,
        remaining: MAX_CALLS,
    };
    match serde_json::from_slice::<Value>(body) {
        Err(_) => Some(response(&Value::Null, Err(error(-32700, "Parse error")))),
        Ok(Value::Array(batch)) => {
            if batch.is_empty() || batch.len() > MAX_CALLS {
                return Some(response(
                    &Value::Null,
                    Err(error(-32600, "Invalid Request")),
                ));
            }
            let replies: Vec<_> = batch.iter().filter_map(|r| request.single(r)).collect();
            (!replies.is_empty()).then_some(Value::Array(replies))
        }
        Ok(value) => request.single(&value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dispatch_test(request: Value) -> Option<Value> {
        dispatch(
            &serde_json::to_vec(&request).unwrap(),
            &|s| s == "test",
            &|method, args| {
                assert_eq!(method, "aria2.addUri");
                assert_eq!(args, &[json!(["https://example.com/a"])]);
                Ok(json!("0123456789abcdef"))
            },
        )
    }

    #[test]
    fn batch_checks_each_token_and_skips_notification_responses() {
        let request = json!({"id":"a","jsonrpc":"2.0","method":"aria2.addUri","params":["token:test",["https://example.com/a"]]});
        let batch = json!([request, {"method":"aria2.addUri","params":["token:test",["https://example.com/a"]]},
            {"id":2,"method":"aria2.addUri","params":["token:wrong"]},
            {"id":3,"method":"aria2.addUri","params":[]},
            {"id":4,"method":"aria2.shutdown","params":["token:test"]}]);
        let replies = dispatch_test(batch).unwrap();
        assert_eq!(replies.as_array().unwrap().len(), 4);
        assert_eq!(
            replies[0],
            json!({"jsonrpc":"2.0","id":"a","result":"0123456789abcdef"})
        );
        assert_eq!(replies[1]["id"], 2);
        assert_eq!(replies[1]["error"]["message"], "Unauthorized");
        assert_eq!(replies[2]["error"]["code"], 1);
        assert_eq!(replies[3]["error"]["code"], -32601);
        assert!(!replies.to_string().contains("token:"));
        assert!(dispatch_test(json!([{"method":"system.listMethods"}])).is_none());
    }

    #[test]
    fn multicall_uses_nested_auth_and_wraps_each_success() {
        let result = dispatch_test(json!({"id":9,"method":"system.multicall","params":[[
            {"methodName":"aria2.addUri","params":["token:test", ["https://example.com/a"]]},
            {"methodName":"aria2.addUri","params":[["https://example.com/a"]]},
            {"methodName":"system.multicall","params":["token:test",[]]}
        ]]}))
        .unwrap();
        assert_eq!(result["result"][0], json!(["0123456789abcdef"]));
        assert_eq!(result["result"][1]["message"], "Unauthorized");
        assert_eq!(result["result"][2]["code"], -32601);
    }

    #[test]
    fn invalid_calls_are_reported_without_running_them() {
        let parsed = dispatch(b"{", &|_| false, &|_, _| panic!()).unwrap();
        assert_eq!(parsed["error"]["code"], -32700);
        for value in [
            json!([]),
            json!(true),
            json!({"id":{}, "method":"aria2.addUri"}),
            json!({"jsonrpc":"1.0","method":"test"}),
        ] {
            assert_eq!(dispatch_test(value).unwrap()["error"]["code"], -32600);
        }
        assert_eq!(
            dispatch_test(json!({"id":0,"method":"aria2.addUri","params":{}})).unwrap()["error"]
                ["code"],
            -32602
        );
    }
}
