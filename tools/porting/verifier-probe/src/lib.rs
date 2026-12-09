//! KOS-013 probe. Not the port (that is KOS-314, upstream); it shows that the
//! dependency configuration a `no_std` + `alloc` verifier would use builds for
//! `x86_64-unknown-none` and computes the same values as upstream's `std` build
//! for the pilot-a1 vectors.
//!
//! Types and functions follow FZKML/fzkml at
//! 780e723eda17f0198998748f124d0825c4a1d0cd (Apache-2.0):
//! `aggregation/{mod,envelope,keys,crypto,roles}.rs` and `proof.rs`. Field order
//! matters, because identities are SHA-256 over `serde_json` output.
//! Every function here takes bytes and returns a value: no paths, clock or
//! randomness.
#![no_std]
extern crate alloc;

use alloc::{string::String, vec, vec::Vec};
use ark_bn254::{Bn254, Fr as CircuitField};
use ark_ec::{AffineRepr, CurveGroup};
use ark_ed_on_bn254::EdwardsAffine;
use ark_ff::PrimeField;
use ark_groth16::{Groth16, PreparedVerifyingKey, Proof, VerifyingKey, prepare_verifying_key};
use ark_serialize::{CanonicalDeserialize, CanonicalSerialize};
use ed25519_dalek::{Signature, VerifyingKey as SigningPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub type Id = [u8; 32];
pub type Result<T> = core::result::Result<T, &'static str>;

fn ensure(ok: bool, code: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(code) }
}

/// Upstream `aggregation::hash`: SHA-256 of domain, a zero byte and the
/// `serde_json` encoding.
pub fn hash<T: Serialize>(domain: &str, value: &T) -> Result<Id> {
    let mut h = Sha256::new();
    h.update(domain.as_bytes());
    h.update([0]);
    h.update(serde_json::to_vec(value).map_err(|_| "canonical-json")?);
    Ok(h.finalize().into())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub version: u32,
    pub sequence: u32,
    pub model_id: String,
    pub model_version: String,
    pub model: i64,
    pub optimizer: String,
    pub momentum: Option<Vec<i64>>,
    pub error_feedback: Option<Vec<i64>>,
    pub preprocessing: Id,
    pub initialization: Id,
    pub local_steps: u32,
    pub policy: Id,
    pub snapshot: Id,
    pub value_kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub version: u32,
    pub profile_digest: Id,
    pub relation_id: Id,
    pub key_epoch: u32,
    pub session: Id,
    pub round: u32,
    pub parent: State,
    pub clients: [Id; 3],
    pub weights: [u32; 3],
    pub recipients: [[u8; 32]; 3],
    pub recipient_encryption_keys: [[u8; 32]; 3],
    pub issuer: [u8; 32],
    pub authority: [u8; 32],
    pub proof_key: Id,
    pub dimensions: u32,
    pub encoding: String,
    pub max_corrupt_recipients: u32,
    pub max_unavailable_recipients: u32,
    pub max_contributions_per_entity: u32,
    #[serde(deserialize_with = "Option::deserialize")]
    pub supersedes: Option<Id>,
    pub expires_at: u64,
    #[serde(deserialize_with = "Option::deserialize")]
    pub parent_release: Option<Id>,
}
impl Context {
    pub fn id(&self) -> Result<Id> {
        hash("aggregation-context-v2", self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    pub serial: Id,
    pub entity: Id,
    pub public_key: [u8; 32],
    pub first_round: u32,
    pub last_round: u32,
    pub signature: Vec<u8>,
}
impl Credential {
    pub fn body(&self) -> Result<Id> {
        hash(
            "issuer-credential-v1",
            &(
                self.serial,
                self.entity,
                self.public_key,
                self.first_round,
                self.last_round,
            ),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contribution {
    pub context: Id,
    pub credential: Credential,
    pub weight: u32,
    pub output: Vec<u8>,
    pub coefficient: Vec<u8>,
    pub data: Vec<u8>,
    pub child_state: Id,
    pub proof: Vec<u8>,
    pub signature: Vec<u8>,
}
impl Contribution {
    pub fn body(&self) -> Result<Id> {
        hash(
            "signed-contribution-v1",
            &(
                self.context,
                &self.credential,
                self.weight,
                &self.output,
                &self.coefficient,
                &self.data,
                self.child_state,
                &self.proof,
            ),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub envelope_version: u64,
    pub profile_id: String,
    pub profile_sha256: String,
    pub relation_id: String,
    pub proof_key: String,
    pub key_epoch: u32,
    pub parent: String,
    pub context_id: String,
    pub contribution: Contribution,
}

pub const MAX_ENVELOPE_BYTES: usize = 65_536;

/// Upstream `Envelope::decode`: size, then one JSON value with only ASCII
/// whitespace after it, then version, then fields.
pub fn decode_envelope(bytes: &[u8]) -> Result<Envelope> {
    ensure(bytes.len() <= MAX_ENVELOPE_BYTES, "envelope-oversized")?;
    let mut stream = serde_json::Deserializer::from_slice(bytes).into_iter::<Value>();
    let value = match stream.next() {
        Some(Ok(value)) => value,
        _ => return Err("envelope-encoding"),
    };
    ensure(
        bytes[stream.byte_offset()..]
            .iter()
            .all(u8::is_ascii_whitespace),
        "envelope-trailing-bytes",
    )?;
    ensure(value.is_object(), "envelope-encoding")?;
    ensure(
        value.get("envelope_version").and_then(Value::as_u64) == Some(1),
        "envelope-version",
    )?;
    serde_json::from_value(value).map_err(|_| "envelope-encoding")
}

/// The `context` member of a round file, as upstream's `verify_envelope`
/// reads it (through `Value`, then `to_vec`, then the typed struct).
pub fn round_context(bytes: &[u8]) -> Result<Context> {
    let round: Value = serde_json::from_slice(bytes).map_err(|_| "unsupported-profile")?;
    let context = serde_json::to_vec(round.get("context").ok_or("unsupported-profile")?)
        .map_err(|_| "unsupported-profile")?;
    serde_json::from_slice(&context).map_err(|_| "unsupported-profile")
}

/// Lowercase hex, as upstream `profile::hex`.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|b| [DIGITS[(b >> 4) as usize], DIGITS[(b & 15) as usize]])
        .map(char::from)
        .collect()
}

/// A verifying-key file (upstream `keys.rs`): header, canonical compressed
/// Groth16 key, key ID = SHA-256 of the body. Returns (key epoch, key ID, key).
pub fn verifying_key(bytes: &[u8]) -> Result<(u32, Id, PreparedVerifyingKey<Bn254>)> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8]> {
        let end = at.checked_add(n).ok_or("key-file-encoding")?;
        let slice = bytes.get(at..end).ok_or("key-file-encoding")?;
        at = end;
        Ok(slice)
    };
    ensure(take(8)? == b"FZKMLKEY", "key-file-header")?;
    ensure(take(2)? == 1u16.to_le_bytes(), "key-file-header")?;
    ensure(take(1)?[0] == 2, "key-file-header")?;
    let backend_len = take(1)?[0] as usize;
    ensure(
        take(backend_len)? == b"groth16-bn254-arkworks-0.5",
        "key-file-header",
    )?;
    ensure(take(1)?[0] == 32, "key-file-header")?;
    let _relation = take(32)?;
    let epoch = u32::from_le_bytes(take(4)?.try_into().map_err(|_| "key-file-encoding")?);
    let key_id: Id = take(32)?.try_into().map_err(|_| "key-file-encoding")?;
    let body_len = u32::from_le_bytes(take(4)?.try_into().map_err(|_| "key-file-encoding")?);
    let body = take(body_len as usize)?;
    ensure(at == bytes.len(), "key-file-encoding")?;
    let vk = VerifyingKey::<Bn254>::deserialize_compressed(body).map_err(|_| "key-file-encoding")?;
    let mut again = Vec::new();
    vk.serialize_compressed(&mut again)
        .map_err(|_| "key-file-encoding")?;
    ensure(again == body, "key-file-encoding")?;
    let digest: Id = Sha256::digest(body).into();
    ensure(digest == key_id, "key-file-digest")?;
    Ok((epoch, key_id, prepare_verifying_key(&vk)))
}

/// Upstream `roles::verify_signature`.
pub fn verify_signature(key: [u8; 32], body: Id, signature: &[u8]) -> Result<()> {
    ensure(signature.len() == 64, "signature-length")?;
    let public = SigningPublicKey::from_bytes(&key).map_err(|_| "credential-key")?;
    let signature = Signature::from_slice(signature).map_err(|_| "signature-encoding")?;
    public
        .verify_strict(&body, &signature)
        .map_err(|_| "authentication-failed")
}

fn field(v: i128) -> CircuitField {
    if v >= 0 {
        CircuitField::from(v as u128)
    } else {
        -CircuitField::from(v.unsigned_abs())
    }
}

fn point(bytes: &[u8]) -> Result<EdwardsAffine> {
    ensure(bytes.len() == 32, "point-length")?;
    EdwardsAffine::deserialize_compressed(bytes)
        .map(|p| p.into_group().into_affine())
        .map_err(|_| "point-subgroup-encoding")
}

/// Upstream `crypto::verify_proof` without the context checks it shares with
/// the rest of the verifier: the Groth16 check over the six public inputs.
pub fn verify_proof(
    vk: &PreparedVerifyingKey<Bn254>,
    context: &Context,
    c: &Contribution,
) -> Result<bool> {
    ensure(c.proof.len() == 128, "proof-length")?;
    let output = point(&c.output)?;
    let data = point(&c.data)?;
    let proof = Proof::<Bn254>::deserialize_compressed(c.proof.as_slice())
        .map_err(|_| "proof-canonical-encoding")?;
    let public = vec![
        CircuitField::from_le_bytes_mod_order(&context.id()?[..31]),
        field(context.parent.model.into()),
        output.x,
        output.y,
        data.x,
        data.y,
    ];
    Groth16::<Bn254>::verify_proof(vk, &proof, &public)
        .map_err(|_| "private-transition-verification")
}
