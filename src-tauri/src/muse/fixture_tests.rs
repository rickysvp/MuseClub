//! 契约测试：用 `tests/fixtures/` 里的 5 条线格式帧复放协议解析。
//!
//! 为什么要这组测试：协议是本工程唯一会「悄悄坏掉」的地方。端点变了、
//! 帧结构变了、额度字段换了，都会表现为「能连上但没内容」。有 fixture
//! 才能在上游改版时先失败在测试里，而不是失败在用户面前。
//!
//! 注意 `captured` 字段：Task 0 这 5 条是按代码结构合成的（没有账号可录），
//! Task 1 必须用真实账号重录并把它改成 true —— 只有真实帧才能证明协议没变。

use serde_json::Value;

use super::legacy::{self, GatewayLease};
use super::types::ProtocolOutcome;

fn load(name: &str) -> Value {
  let raw = match name {
    "noise_chunk_subscribe" => include_str!("../../tests/fixtures/noise_chunk_subscribe.json"),
    "auth_check_ok" => include_str!("../../tests/fixtures/auth_check_ok.json"),
    "auth_check_expired" => include_str!("../../tests/fixtures/auth_check_expired.json"),
    "subscription_rsc" => include_str!("../../tests/fixtures/subscription_rsc.json"),
    "gateway_lease" => include_str!("../../tests/fixtures/gateway_lease.json"),
    other => panic!("未知 fixture: {other}"),
  };
  serde_json::from_str(raw).expect("fixture 必须是合法 JSON")
}

fn str_at<'a>(v: &'a Value, path: &[&str]) -> &'a str {
  let mut cur = v;
  for key in path {
    cur = cur.get(*key).unwrap_or_else(|| panic!("缺少字段 {key}"));
  }
  cur
    .as_str()
    .unwrap_or_else(|| panic!("字段 {path:?} 不是字符串"))
}

#[test]
fn noise_chunk_decodes_into_the_subscribe_request() {
  let fx = load("noise_chunk_subscribe");
  let frame = {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
      .decode(str_at(&fx, &["wire", "frameBase64"]))
      .expect("frameBase64 必须合法")
  };

  let chunk = legacy::pb_decode(&frame).expect("chunk 帧必须可解码");
  assert_eq!(
    legacy::pb_get(&chunk, 1).and_then(|f| f.int),
    fx["wire"]["chunkId"].as_u64(),
    "chunk id 必须原样带出"
  );
  let service_req = legacy::pb_get(&chunk, 4)
    .and_then(|f| f.bytes)
    .expect("chunk 帧必须带 service request");
  let req = legacy::pb_decode(service_req).expect("service request 可解码");
  let service_frame = legacy::pb_get(&req, 2)
    .and_then(|f| f.bytes)
    .expect("service request 必须带 service frame");
  let frame_fields = legacy::pb_decode(service_frame).expect("service frame 可解码");
  let app = legacy::pb_get(&frame_fields, 2)
    .and_then(|f| f.bytes)
    .expect("service frame 必须带 app 请求");
  let app_fields = legacy::pb_decode(app).expect("app 请求可解码");

  assert_eq!(
    legacy::pb_get(&app_fields, 1)
      .and_then(|f| f.bytes)
      .map(<[u8]>::to_vec),
    Some(str_at(&fx, &["expect", "verb"]).as_bytes().to_vec())
  );
  assert_eq!(
    legacy::pb_get(&app_fields, 2)
      .and_then(|f| f.bytes)
      .map(<[u8]>::to_vec),
    Some(str_at(&fx, &["expect", "path"]).as_bytes().to_vec())
  );
  assert_eq!(
    legacy::pb_get(&app_fields, 4)
      .and_then(|f| f.bytes)
      .map(<[u8]>::to_vec),
    Some(str_at(&fx, &["expect", "body"]).as_bytes().to_vec())
  );
}

#[test]
fn auth_check_ok_is_recognised() {
  let fx = load("auth_check_ok");
  let status = fx["wire"]["status"].as_u64().unwrap() as u16;
  match legacy::classify_auth_response(status, str_at(&fx, &["wire", "responseBody"])) {
    ProtocolOutcome::Ok(true) => {}
    other => panic!("应为 Ok(true)，实际 {other:?}"),
  }
}

#[test]
fn auth_check_expired_asks_for_relogin() {
  let fx = load("auth_check_expired");
  let status = fx["wire"]["status"].as_u64().unwrap() as u16;
  match legacy::classify_auth_response(status, str_at(&fx, &["wire", "responseBody"])) {
    ProtocolOutcome::NeedsAuth(_) => {}
    other => panic!("应为 NeedsAuth，实际 {other:?}"),
  }
}

#[test]
fn subscription_rsc_yields_quota_numbers() {
  let fx = load("subscription_rsc");
  let body = str_at(&fx, &["wire", "responseBody"]);
  let (quota_text, remaining, detail) =
    legacy::parse_muse_subscription_response(body).expect("必须解析出订阅节点");
  let expect = &fx["expect"];

  assert_eq!(quota_text.as_deref(), expect["quotaText"].as_str());
  assert_eq!(
    remaining.map(i64::from),
    expect["remainingPercent"].as_i64()
  );
  assert_eq!(detail.plan_label, expect["planLabel"].as_str().unwrap());
  assert_eq!(
    detail.plan_used_percent.map(i64::from),
    expect["planUsedPercent"].as_i64()
  );
  assert_eq!(detail.extra_label.as_deref(), expect["extraLabel"].as_str());
  assert_eq!(
    detail.extra_used_percent.map(i64::from),
    expect["extraUsedPercent"].as_i64()
  );
}

#[test]
fn gateway_lease_maps_to_noise_ws_url() {
  let fx = load("gateway_lease");
  let body = &fx["wire"]["responseBody"];
  match legacy::parse_gateway_lease(body) {
    GatewayLease::Assigned { vm_id, gateway, .. } => {
      assert_eq!(vm_id, str_at(&fx, &["expect", "vmId"]));
      assert_eq!(
        legacy::resolve_noise_ws_url(&gateway).as_str(),
        str_at(&fx, &["expect", "noiseWs"])
      );
    }
    other => panic!("应为 Assigned，实际 {other:?}"),
  }
}

#[test]
fn gateway_lease_banned_is_fatal_not_retry() {
  let body = serde_json::json!({ "status": "banned", "vmName": "vm-1" });
  assert_eq!(
    legacy::parse_gateway_lease(&body),
    GatewayLease::Fatal("banned".to_string())
  );
}

#[test]
fn noise_ws_falls_back_to_default_for_private_hosts() {
  assert_eq!(
    legacy::resolve_noise_ws_url("10.0.0.5:8080").as_str(),
    super::endpoints::DEFAULT_MUSE_NOISE_WS
  );
}
