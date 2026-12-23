use sha2::{Digest, Sha256};

type Block = [u8; 32];

/// HMAC_DRBG with SHA-256 (NIST SP 800-90A Rev. 1, 10.1.2).
pub(crate) struct Drbg {
    key: Block,
    v: Block,
}

impl Drbg {
    /// From seed material: entropy, a nonce, and what else tells apart.
    pub(crate) fn new(seed: &[&[u8]]) -> Self {
        let mut d = Drbg {
            key: [0; 32],
            v: [1; 32],
        };
        d.update(seed);
        d
    }

    fn update(&mut self, data: &[&[u8]]) {
        for round in 0..2 {
            self.key = hmac(&self.key, &[&self.v, &[round]], data);
            self.v = hmac(&self.key, &[&self.v], &[]);
            if data.iter().all(|d| d.is_empty()) {
                break;
            }
        }
    }

    /// Fill `out`, with `more` mixed in first. What the state is afterwards
    /// does not tell what `out` was.
    pub(crate) fn fill(&mut self, out: &mut [u8], more: &[u8]) {
        if !more.is_empty() {
            self.update(&[more]);
        }
        for chunk in out.chunks_mut(32) {
            self.v = hmac(&self.key, &[&self.v], &[]);
            chunk.copy_from_slice(&self.v[..chunk.len()]);
        }
        self.update(&[more]);
    }
}

/// HMAC-SHA-256 (RFC 2104) of `a` and `b`, joined, under a 32-byte key.
fn hmac(key: &Block, a: &[&[u8]], b: &[&[u8]]) -> Block {
    let mut pad = [0; 64];
    pad[..32].copy_from_slice(key);
    let mut inner = Sha256::new_with_prefix(pad.map(|b| b ^ 0x36));
    for part in a.iter().chain(b) {
        inner.update(part);
    }
    Sha256::new_with_prefix(pad.map(|b| b ^ 0x5C))
        .chain_update(inner.finalize())
        .finalize()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    /// RFC 6979 takes its nonces from this generator. Appendix A.2.5: P-256,
    /// SHA-256, message "sample". The digest is below the group's order.
    #[test]
    fn gives_the_nonce_of_rfc_6979() {
        let key = hex("C9AFA9D845BA75166B5C215767B1D6934E50C3DB36E89B127B8A622B120F6721");
        let digest = Sha256::digest("sample");
        let mut k = [0; 32];
        Drbg::new(&[&key, &digest]).fill(&mut k, &[]);
        let want = "A6E3C57DD01ABE90086538398355DD4C3B17AA873382B0F24D6129493D8AAD60";
        assert_eq!(k.to_vec(), hex(want));
    }

    /// Against a few lines of Python with its `hmac` module.
    #[test]
    fn gives_what_another_implementation_does() {
        let mut d = Drbg::new(&[crate::TEST_SEED]);
        let mut out = [0; 256];
        let mut next = |n: usize, more: &[u8]| {
            d.fill(&mut out[..n], more);
            out[n.saturating_sub(32)..n].to_vec()
        };
        assert_eq!(
            next(32, b""),
            hex("ea41f613c07bb618ddfe4a7e63eda8936cb45b0ccea83dd7d2aed98a12424de7")
        );
        assert_eq!(next(5, b""), hex("4f4ec2ff97"));
        assert_eq!(
            next(256, b"more"),
            hex("c83856e44b6b5ecbb985d124882f8542313c595b64773bf0c0ef7cdef6e9cccd")
        );
        assert_eq!(
            next(32, b""),
            hex("ac4efd52238b430ccdb391d07e9fccf5f373115434c6ed639c76309c99d407ae")
        );
    }
}
