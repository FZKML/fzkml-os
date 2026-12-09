//! Runs the probe's no_std dependency configuration on the host against the
//! imported pilot-a1 vectors. `PILOT_A1` names the vector directory
//! (fixtures/pilot-a1/upstream/specs/vectors/pilot-a1); the script sets it.
use fzkml_verifier_probe::*;

fn read(name: &str) -> Vec<u8> {
    let dir = std::env::var("PILOT_A1").expect("PILOT_A1 names the vector directory");
    std::fs::read(format!("{dir}/{name}")).expect("vector file")
}
fn envelope(name: &str) -> Envelope {
    decode_envelope(&read(&format!("{name}/envelope.json"))).expect("decodes")
}
fn round() -> Context {
    round_context(&read("round.json")).expect("round context")
}
fn key(epoch: u32) -> (u32, Id, ark_groth16::PreparedVerifyingKey<ark_bn254::Bn254>) {
    let name = match epoch {
        3 => "keys/verifying-e3-e187f719f7f2592a.key",
        _ => "keys/verifying-e4-8f5125b6aac38462.key",
    };
    verifying_key(&read(name)).expect("canonical verifying key")
}

#[test]
fn identities_match_upstream_std_build() {
    // The envelope's context and parent IDs were computed by upstream's std
    // build; equal IDs mean the alloc-only serde_json encodes byte for byte
    // the same.
    let (context, e) = (round(), envelope("positive-001"));
    assert_eq!(hex(&context.id().unwrap()), e.context_id);
    assert_eq!(
        hex(&hash("complete-state-v2", &context.parent).unwrap()),
        e.parent
    );
    assert_eq!(e.contribution.context, context.id().unwrap());
}

#[test]
fn key_files_decode_canonically_with_their_ids() {
    let (epoch, id, _) = key(3);
    assert_eq!((epoch, hex(&id)), (3, envelope("positive-001").proof_key));
    assert_eq!(key(4).0, 4);
}

#[test]
fn positive_signatures_and_proof_verify() {
    let (context, e) = (round(), envelope("positive-001"));
    let c = &e.contribution;
    verify_signature(context.issuer, c.credential.body().unwrap(), &c.credential.signature)
        .expect("issuer signature");
    verify_signature(c.credential.public_key, c.body().unwrap(), &c.signature)
        .expect("client signature");
    assert_eq!(verify_proof(&key(3).2, &context, c), Ok(true));
}

#[test]
fn proofs_fail_under_another_parent_or_key() {
    let (context, (_, _, e3), (_, _, e4)) = (round(), key(3), key(4));
    let positive = envelope("positive-001").contribution;
    let mut moved = context.clone();
    moved.parent.model += 1;
    assert_eq!(verify_proof(&e3, &moved, &positive), Ok(false));
    assert_eq!(verify_proof(&e4, &context, &positive), Ok(false));
    // Valid proofs, but not for this round: parent model 9, and the epoch-4 key.
    assert_eq!(
        verify_proof(&e3, &context, &envelope("wrong-parent-001").contribution),
        Ok(false)
    );
    assert_eq!(
        verify_proof(&e3, &context, &envelope("wrong-key-001").contribution),
        Ok(false)
    );
}

#[test]
fn envelope_decoding_rejections_match_the_manifest() {
    let code = |bytes: &[u8]| decode_envelope(bytes).err();
    assert_eq!(code(&read("trailing-bytes-001/envelope.json")), Some("envelope-trailing-bytes"));
    assert_eq!(code(&read("unknown-version-001/envelope.json")), Some("envelope-version"));
    let mut padded = read("positive-001/envelope.json");
    padded.resize(65_537, b' ');
    assert_eq!(code(&padded), Some("envelope-oversized"));
    padded.truncate(65_536);
    assert_eq!(code(&padded), None);
}
