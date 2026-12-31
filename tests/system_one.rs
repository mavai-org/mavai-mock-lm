//! System One uses the shopping fixture and retains the original choice request.
mod common;

use common::{Running, record, send};
use serde_json::{Value, json};

#[test]
fn one_state_is_routed_by_two_pinned_revisions() {
    let (_server, port) =
        Running::serving(include_str!("../docs/examples/shopping-system-one-v1.yaml"));
    for (model, label) in [
        ("mock/shopping-v1", "request-recipe"),
        ("mock/shopping-v2", "shopping"),
    ] {
        let packet = json!({"model":model,"state":"Double the rice on my list.",
            "questions":{"intent":{"type":"choice","instructions":"Choose a destination",
            "criteria":{"shopping":"Basket","request-recipe":"Recipe","show-account-status":"Account"}}}});
        let reply = send(port, "POST", "/v1/systemone", &packet.to_string());
        assert_eq!(reply.status, 200);
        let body: Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(body["model"], model);
        assert_eq!(body["answers"]["intent"]["choice"], label);
        assert!(body["usage"]["input_tokens"].is_u64());
        assert_eq!(
            record(port, "/__mock/requests").last().unwrap()["body"],
            packet
        );
    }
    assert_eq!(send(port, "POST", "/v1/systemone", "{}").status, 400);
}
