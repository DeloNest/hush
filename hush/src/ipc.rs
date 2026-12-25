//! Strict IPC protocol and security helpers for the persistent elevated hardware helper.
//! - The main GUI (`hisn-app.exe`) stays non-elevated so AppContainer isolation never breaks.
//! - The elevated helper accepts ONLY this strict allowlist of JSON commands over a Named Pipe
//!   protected by a per-user DACL (SYSTEM + Administrators + current user SID only; no Everyone,
//!   no AppContainer SIDs).
use crate::{nvapi::NvapiCapabilities, pawnio::PawnIoProbe, sensors::Telemetry};
use serde::{Deserialize, Serialize};

/// Strict command allowlist accepted by `--hw-helper`. Unknown fields/variants are rejected.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum HelperRequest {
    Ping,
    ProbeHardware,
    ReadSensors,
    RevertAll,
    Shutdown,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct HardwareProbeReport {
    pub nvapi: NvapiCapabilities,
    pub pawnio: PawnIoProbe,
    pub helper_elevated: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum HelperResponse {
    Pong { pid: u32, elevated: bool },
    Probe { report: HardwareProbeReport },
    Sensors { telemetry: Box<Telemetry> },
    Ok,
    Error { message: String },
}

/// Builds a strict SDDL string granting access ONLY to SYSTEM, Administrators, and `user_sid`.
/// Explicitly excludes Everyone (`WD`), Authenticated Users (`AU`), and AppContainer (`AC`).
pub fn pipe_sddl(user_sid: &str) -> Result<String, String> {
    if !user_sid.starts_with("S-1-5-21-") {
        return Err("invalid user SID format".into());
    }
    if !user_sid.chars().all(|c| c.is_ascii_digit() || c == 'S' || c == '-') {
        return Err("unsafe characters in user SID".into());
    }
    Ok(format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;{user_sid})"))
}

/// Deterministic per-user Named Pipe path.
pub fn pipe_name(user_sid: &str) -> Result<String, String> {
    let _ = pipe_sddl(user_sid)?;
    Ok(format!(r"\\.\pipe\HisnHwHelper_{user_sid}"))
}

/// Parses a single JSON line into a validated `HelperRequest`, rejecting unknown commands or extra fields.
pub fn parse_request(line: &str) -> Result<HelperRequest, String> {
    if line.len() > 4096 {
        return Err("request too large".into());
    }
    let val: serde_json::Value = serde_json::from_str(line.trim()).map_err(|e| format!("invalid json: {e}"))?;
    let obj = val.as_object().ok_or("request must be a JSON object")?;
    if obj.len() != 1 || !obj.contains_key("cmd") {
        return Err("unexpected fields in request".into());
    }
    serde_json::from_value::<HelperRequest>(val).map_err(|e| format!("invalid request: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sddl_restricts_to_user_and_admins_never_everyone_or_appcontainer() {
        let sddl = pipe_sddl("S-1-5-21-123456789-987654321-111111111-1001").unwrap();
        assert!(sddl.contains("(A;;GRGW;;;S-1-5-21-123456789-987654321-111111111-1001)"));
        assert!(sddl.contains("(A;;GA;;;SY)"));
        assert!(sddl.contains("(A;;GA;;;BA)"));
        assert!(!sddl.contains("WD"));
        assert!(!sddl.contains("AC"));
    }

    #[test]
    fn rejects_invalid_sid_injection() {
        assert!(pipe_sddl("S-1-5-21-123)(A;;GA;;;WD").is_err());
        assert!(pipe_sddl("WD").is_err());
    }

    #[test]
    fn allowlist_accepts_known_and_rejects_unknown_commands() {
        assert_eq!(parse_request(r#"{"cmd":"ping"}"#).unwrap(), HelperRequest::Ping);
        assert_eq!(parse_request(r#"{"cmd":"probe_hardware"}"#).unwrap(), HelperRequest::ProbeHardware);
        assert_eq!(parse_request(r#"{"cmd":"revert_all"}"#).unwrap(), HelperRequest::RevertAll);
        assert!(parse_request(r#"{"cmd":"exec_shell","arg":"whoami"}"#).is_err());
        assert!(parse_request(r#"{"cmd":"ping","extra":1}"#).is_err());
    }
}
