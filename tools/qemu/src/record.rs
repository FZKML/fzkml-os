//! Evidence record v1 (`schemas/evidence-v1.json`) and its validation.

use serde::Serialize;
use serde_json::Value;

pub(crate) const SCHEMA: &str = include_str!("../../../schemas/evidence-v1.json");
pub(crate) const SCHEMA_VERSION: &str = "1.2.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome {
    Pass,
    Fail,
    Timeout,
    Error,
}

impl Outcome {
    pub(crate) fn parse(s: &str) -> Result<Self, String> {
        match s {
            "pass" => Ok(Self::Pass),
            "fail" => Ok(Self::Fail),
            "timeout" => Ok(Self::Timeout),
            "error" => Ok(Self::Error),
            _ => Err(format!("unknown outcome '{s}'")),
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Record {
    pub(crate) schema_version: &'static str,
    pub(crate) record_kind: &'static str,
    pub(crate) name: String,
    pub(crate) created_utc: String,
    pub(crate) source_revision: String,
    pub(crate) source_tree_clean: Option<bool>,
    pub(crate) payload: String,
    pub(crate) outcome: Outcome,
    pub(crate) expected_outcome: Outcome,
    pub(crate) artifacts: Vec<Artifact>,
    pub(crate) firmware: Firmware,
    pub(crate) machine: Machine,
    pub(crate) command: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) screenshots: Vec<Screenshot>,
    pub(crate) serial: Serial,
    pub(crate) exit: Exit,
    pub(crate) tests: Vec<TestResult>,
    pub(crate) panic: Panic,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) entropy: Option<Entropy>,
    pub(crate) environment: Environment,
}

#[derive(Debug, Serialize)]
pub(crate) struct Artifact {
    pub(crate) role: String,
    pub(crate) path: String,
    pub(crate) sha256: String,
    pub(crate) bytes: u64,
    pub(crate) version: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Firmware {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) pinned: bool,
    pub(crate) files: Vec<FirmwareFile>,
}

#[derive(Debug, Serialize)]
pub(crate) struct FirmwareFile {
    pub(crate) role: String,
    pub(crate) path: String,
    pub(crate) sha256: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct Machine {
    pub(crate) emulator: &'static str,
    pub(crate) emulator_version: String,
    pub(crate) machine_type: String,
    pub(crate) cpus: u32,
    pub(crate) memory_mib: u32,
    pub(crate) accel: String,
    pub(crate) devices: Vec<String>,
}

/// A display capture (schema 1.1.0).
#[derive(Debug, Serialize)]
pub(crate) struct Screenshot {
    pub(crate) path: String,
    pub(crate) sha256: String,
    pub(crate) bytes: u64,
    pub(crate) format: &'static str,
    pub(crate) after_serial_line: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct Serial {
    pub(crate) path: String,
    pub(crate) sha256: String,
    pub(crate) bytes: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct Exit {
    pub(crate) debug_exit_value: Option<u8>,
    pub(crate) process_exit_code: Option<i32>,
    pub(crate) timed_out: bool,
    pub(crate) duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct TestResult {
    pub(crate) name: String,
    pub(crate) outcome: &'static str,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Panic {
    pub(crate) detected: bool,
    pub(crate) message: Option<String>,
}

/// The kernel's entropy (schema 1.2.0).
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Entropy {
    pub(crate) state: String,
    pub(crate) sources: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct Environment {
    pub(crate) harness: &'static str,
    pub(crate) harness_version: &'static str,
    pub(crate) host_os: String,
    pub(crate) runner_image: Option<String>,
}

/// Validates a JSON value against the embedded schema. Returns every error.
pub(crate) fn validate(instance: &Value) -> Result<(), Vec<String>> {
    let schema: Value = serde_json::from_str(SCHEMA).map_err(|e| vec![format!("schema: {e}")])?;
    let validator = jsonschema::validator_for(&schema).map_err(|e| vec![format!("schema: {e}")])?;
    let errors: Vec<String> = validator
        .iter_errors(instance)
        .map(|e| format!("{}: {}", e.instance_path(), e))
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample() -> Record {
        let digest = "0".repeat(64);
        Record {
            schema_version: SCHEMA_VERSION,
            record_kind: "emulator",
            name: "sample".into(),
            created_utc: "2026-12-07T00:00:00Z".into(),
            source_revision: "unknown".into(),
            source_tree_clean: None,
            payload: "test-stub".into(),
            outcome: Outcome::Pass,
            expected_outcome: Outcome::Pass,
            artifacts: vec![Artifact {
                role: "efi-app".into(),
                path: "stub.efi".into(),
                sha256: digest.clone(),
                bytes: 1,
                version: None,
            }],
            firmware: Firmware {
                name: "ovmf".into(),
                version: "test".into(),
                pinned: true,
                files: vec![],
            },
            machine: Machine {
                emulator: "qemu",
                emulator_version: "8.2.2".into(),
                machine_type: "q35".into(),
                cpus: 1,
                memory_mib: 256,
                accel: "tcg".into(),
                devices: vec![],
            },
            command: vec!["qemu-system-x86_64".into()],
            screenshots: Vec::new(),
            serial: Serial {
                path: "serial.log".into(),
                sha256: digest,
                bytes: 0,
            },
            exit: Exit {
                debug_exit_value: Some(0x10),
                process_exit_code: Some(33),
                timed_out: false,
                duration_ms: 1,
            },
            tests: vec![],
            panic: Panic {
                detected: false,
                message: None,
            },
            entropy: None,
            environment: Environment {
                harness: "fzkml-qemu",
                harness_version: "test",
                host_os: "test".into(),
                runner_image: None,
            },
        }
    }

    fn value(r: &Record) -> Value {
        serde_json::to_value(r).unwrap()
    }

    #[test]
    fn sample_is_valid() {
        validate(&value(&sample())).unwrap();
    }

    #[test]
    fn pass_with_panic_is_invalid() {
        let mut r = sample();
        r.panic.detected = true;
        assert!(validate(&value(&r)).is_err());
    }

    #[test]
    fn entropy_must_be_a_state_and_fit_its_sources() {
        let with = |state: &str, sources: &str| {
            let mut r = sample();
            r.entropy = Some(Entropy {
                state: state.into(),
                sources: sources.into(),
            });
            validate(&value(&r)).is_ok()
        };
        assert!(with("Ready", "rdseed+firmware") && with("Unavailable", "none"));
        assert!(with("TestDeterministic", "fixed-seed"));
        assert!(!with("Good", "rdseed") && !with("Ready", "guess"));
        // Test numbers cannot be recorded as real ones, nor the reverse.
        assert!(!with("Ready", "fixed-seed") && !with("TestDeterministic", "rdseed"));
    }

    #[test]
    fn bad_digest_is_invalid() {
        let mut r = sample();
        r.serial.sha256 = "abc".into();
        assert!(validate(&value(&r)).is_err());
    }

    #[test]
    fn physical_record_needs_machine_identity_and_no_command() {
        let mut v = value(&sample());
        v["record_kind"] = "physical".into();
        // Emulator machine block and a command line: both wrong for physical.
        assert!(validate(&v).is_err());
        v.as_object_mut().unwrap().remove("command");
        v["machine"] = serde_json::json!({
            "machine_id": "reference-x86_64-a",
            "vendor": "v",
            "model": "m",
            "firmware_revision": "1.0",
            "operator": "o",
            "procedure": "p"
        });
        validate(&v).unwrap();
        v["machine"]
            .as_object_mut()
            .unwrap()
            .remove("firmware_revision");
        assert!(validate(&v).is_err());
    }

    #[test]
    fn checked_in_samples_are_valid() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/examples");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "json") {
                let v: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                validate(&v).unwrap_or_else(|e| panic!("{}: {e:?}", path.display()));
            }
        }
    }
}
