use rand::Rng;

const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Random base62 string from a cryptographically secure RNG.
pub fn random_base62(len: usize) -> String {
    let mut rng = rand::rng();
    (0..len).map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char).collect()
}

/// Internal video/user id: 12 base62 chars (~71 bits). Only ever shown to logged-in team members.
pub fn new_id() -> String {
    random_base62(12)
}

/// Public share token: 22 base62 chars (~131 bits), unguessable.
pub fn new_share_token() -> String {
    random_base62(22)
}

pub fn is_valid_id(s: &str) -> bool {
    s.len() == 12 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub fn is_valid_share_token(s: &str) -> bool {
    s.len() == 22 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_have_expected_shape() {
        let id = new_id();
        assert!(is_valid_id(&id), "{id}");
        let t = new_share_token();
        assert!(is_valid_share_token(&t), "{t}");
        assert_ne!(new_share_token(), new_share_token());
        assert!(!is_valid_id("../../etc/pa"));
    }
}
