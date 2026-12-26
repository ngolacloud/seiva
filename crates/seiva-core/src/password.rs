//! What a new password has to be: [`PasswordPolicy`].
//!
//! The rules are those of NIST SP 800-63B: a minimum length, room for a long
//! passphrase, and a refusal of what an attacker tries first. There is no rule about
//! digits, capitals or symbols, and no expiry: they push people to `Password1!`.
//!
//! It is here, and not in `seiva::auth`, because the use case that creates an account
//! is the one that checks it, and an `application` may not name `seiva` (ADR 0061).
//!
//! ```
//! use seiva_core::password::{PasswordPolicy, PasswordRefusal};
//!
//! let policy = PasswordPolicy::default();
//! assert!(policy.check("correct horse battery staple", &["alice"]).is_ok());
//! assert_eq!(
//!     policy.check("Password123456789", &["alice"]),
//!     Err(PasswordRefusal::Common),
//! );
//! ```

use std::collections::BTreeSet;

/// The words behind the passwords an attacker tries first, reduced to their letters:
/// `Password123!` is `password`. Extend it with [`PasswordPolicy::refusing`].
const COMMON: &[&str] = &[
    "abcabc",
    "admin",
    "administrator",
    "adminadmin",
    "amor",
    "amote",
    "angola",
    "asdf",
    "asdfgh",
    "asdfghjkl",
    "azerty",
    "azertyuiop",
    "baseball",
    "batman",
    "benfica",
    "changeme",
    "changeit",
    "charlie",
    "computer",
    "contrasena",
    "default",
    "dragon",
    "facebook",
    "flamengo",
    "football",
    "freedom",
    "futebol",
    "google",
    "guest",
    "hello",
    "helloworld",
    "hunter",
    "iloveyou",
    "jesus",
    "jordan",
    "letmein",
    "liverpool",
    "login",
    "luanda",
    "master",
    "michael",
    "minecraft",
    "monkey",
    "mustang",
    "palavrapasse",
    "pass",
    "passphrase",
    "passw",
    "passwd",
    "password",
    "passwort",
    "pokemon",
    "princess",
    "qazwsx",
    "qazwsxedc",
    "qazwsxedcrfv",
    "qwer",
    "qwert",
    "qwerty",
    "qwertyuiop",
    "qwertyuiopasdfghjkl",
    "qwertyuiopasdfghjklzxcvbnm",
    "qwertz",
    "qwertzuiop",
    "root",
    "secret",
    "segredo",
    "seiva",
    "senha",
    "shadow",
    "sporting",
    "starwars",
    "sunshine",
    "superman",
    "test",
    "testtest",
    "trustno",
    "user",
    "welcome",
    "whatever",
    "zaqwsx",
    "zxcvbn",
    "zxcvbnm",
];

/// Why [`PasswordPolicy::check`] refused a password. Its text is for the person who chose
/// the password, and never repeats it.
///
/// `#[non_exhaustive]`: match with a `_` arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PasswordRefusal {
    /// Fewer characters than the policy asks for.
    TooShort {
        /// The fewest characters accepted.
        min: usize,
    },
    /// More characters than the policy accepts.
    TooLong {
        /// The most characters accepted.
        max: usize,
    },
    /// A password an attacker tries first, whatever digits and symbols surround it.
    Common,
    /// One piece repeated (`abcabcabc`) or a run (`123456789`), or little more than that.
    Predictable,
    /// Little more than the account's own name.
    ContainsIdentity,
}

impl std::fmt::Display for PasswordRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooShort { min } => write!(f, "password must have at least {min} characters"),
            Self::TooLong { max } => write!(f, "password must have at most {max} characters"),
            Self::Common => f.write_str("password is too common"),
            Self::Predictable => f.write_str("password repeats itself or is a sequence"),
            Self::ContainsIdentity => f.write_str("password is too close to the account name"),
        }
    }
}

impl std::error::Error for PasswordRefusal {}

/// The rules a **new** password must meet. Check it where an account is created or a
/// password changed, never at login: the passwords already stored still have to work.
///
/// It knows a short list of common passwords, not the leaked ones. For those, ask a
/// breach service or give your own list to [`refusing`](Self::refusing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordPolicy {
    min: usize,
    max: usize,
    refused: BTreeSet<String>,
}

impl Default for PasswordPolicy {
    /// From 15 to 128 characters, the minimum of NIST SP 800-63B for a password that is
    /// the only factor.
    fn default() -> Self {
        Self {
            min: 15,
            max: 128,
            refused: BTreeSet::new(),
        }
    }
}

impl PasswordPolicy {
    /// From 8 to 128 characters, the minimum of NIST SP 800-63B when **every** login also
    /// asks for a second factor.
    #[must_use]
    pub fn with_second_factor() -> Self {
        Self {
            min: 8,
            ..Self::default()
        }
    }

    /// Changes the fewest characters accepted.
    #[must_use]
    pub fn min_length(mut self, min: usize) -> Self {
        self.min = min;
        self
    }

    /// Changes the most characters accepted. Keep it at 64 or more, or a passphrase does
    /// not fit.
    #[must_use]
    pub fn max_length(mut self, max: usize) -> Self {
        self.max = max;
        self
    }

    /// Also refuses these passwords, in any case: the name of the product, a list of leaked
    /// ones.
    #[must_use]
    pub fn refusing<I, S>(mut self, passwords: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.refused
            .extend(passwords.into_iter().map(|p| p.as_ref().to_lowercase()));
        self
    }

    /// Whether `password` may be used by the account that `identity` names: its username,
    /// its email.
    ///
    /// # Errors
    ///
    /// The first [`PasswordRefusal`] that applies.
    pub fn check(&self, password: &str, identity: &[&str]) -> Result<(), PasswordRefusal> {
        let length = password.chars().count();
        if length < self.min {
            return Err(PasswordRefusal::TooShort { min: self.min });
        }
        if length > self.max {
            return Err(PasswordRefusal::TooLong { max: self.max });
        }

        let lower = password.to_lowercase();
        let letters = letters_of(&lower);
        if self.is_common(&lower) || self.is_common(&letters) || without_common(&letters) < 4 {
            return Err(PasswordRefusal::Common);
        }
        let chars: Vec<char> = lower.chars().collect();
        if repeating_unit(&chars).is_some() || is_run(&chars) {
            return Err(PasswordRefusal::Predictable);
        }
        if identity.iter().any(|id| is_identity(&lower, &letters, id)) {
            return Err(PasswordRefusal::ContainsIdentity);
        }
        Ok(())
    }

    /// On a list, itself or the piece it repeats (`passwordpassword`).
    fn is_common(&self, text: &str) -> bool {
        let listed = |t: &str| COMMON.contains(&t) || self.refused.contains(t);
        let chars: Vec<char> = text.chars().collect();
        listed(text)
            || repeating_unit(&chars)
                .is_some_and(|unit| listed(&chars[..unit].iter().collect::<String>()))
    }
}

fn letters_of(text: &str) -> String {
    text.chars().filter(|c| c.is_alphabetic()).collect()
}

/// How many letters are left once the common words are taken out: 2 for `mypassword`. A
/// password with none of them, or with no letters, is not judged by this.
fn without_common(letters: &str) -> usize {
    let mut words: Vec<&str> = COMMON.iter().copied().filter(|w| w.len() >= 5).collect();
    words.sort_by_key(|word| std::cmp::Reverse(word.len()));
    let mut left = letters.to_owned();
    for word in words {
        left = left.replace(word, "");
    }
    if left.len() == letters.len() {
        return usize::MAX;
    }
    left.chars().count()
}

/// The length of the shortest piece that `chars` repeats at least twice; the last copy may
/// be cut.
fn repeating_unit(chars: &[char]) -> Option<usize> {
    (1..=chars.len() / 2).find(|&unit| chars.iter().zip(&chars[unit..]).all(|(a, b)| a == b))
}

/// Whether a few steps describe the whole password: `aaaaaaaaaaaaaaab`,
/// `123456789012345!`. It counts the characters that do **not** follow from the one before,
/// as the same one, the next one up or down, or a pair already seen.
fn is_run(chars: &[char]) -> bool {
    let next = |from: char, to: char| match (from.to_digit(10), to.to_digit(10)) {
        // Digits go round: `8901`.
        (Some(a), Some(b)) => a == b || (a + 1) % 10 == b || (b + 1) % 10 == a,
        _ => u32::from(from).abs_diff(u32::from(to)) <= 1,
    };
    let mut seen = BTreeSet::new();
    let fresh = chars
        .windows(2)
        .filter(|pair| seen.insert((pair[0], pair[1])) && !next(pair[0], pair[1]))
        .count();
    // The first character is always new.
    fresh + 1 < chars.len().div_ceil(3).min(5)
}

/// Whether `name` is all there is to `letters`, but for three letters at most.
fn is_mostly(letters: &str, name: &str) -> bool {
    let name = letters_of(name);
    name.chars().count() >= 3
        && letters.contains(&name)
        && letters.replace(&name, "").chars().count() < 4
}

/// Whether the password is the name of the account, in any case and with any punctuation, or
/// little more than it. For an email the part before the `@` counts too.
fn is_identity(lower: &str, letters: &str, identity: &str) -> bool {
    let bare = |text: &str| -> String { text.chars().filter(|c| c.is_alphanumeric()).collect() };
    let identity = identity.to_lowercase();
    let local = identity.split('@').next().unwrap_or_default();
    [&identity, local]
        .iter()
        .any(|name| lower == *name || same(&bare(lower), &bare(name)) || is_mostly(letters, name))
}

/// Equal, and not both empty: a password of symbols has no letters or digits to compare.
fn same(a: &str, b: &str) -> bool {
    !a.is_empty() && a == b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(password: &str) -> Option<PasswordRefusal> {
        PasswordPolicy::default()
            .check(password, &["alice", "ana.silva@example.com"])
            .err()
    }

    #[test]
    fn a_passphrase_and_a_random_password_are_accepted() {
        for password in [
            "correct horse battery staple",
            "o rio corre para o mar",
            "xK9#mQ2$vL7@pR4!",
            "739201746352891",
            "alice prefers mangoes in June",
            "monkeys like the yellow ones",
            "8f3a1c9e7b2d4056",
        ] {
            assert_eq!(refusal(password), None, "{password}");
        }
    }

    #[test]
    fn length_is_counted_in_characters_and_bounded_both_ways() {
        assert_eq!(
            refusal("çãõéíóúâêôàüñç"),
            Some(PasswordRefusal::TooShort { min: 15 }),
            "14 characters, 28 bytes"
        );
        assert_eq!(refusal("çãõéíóúâêôàüñçx"), None);

        let long: String = ('a'..='z').cycle().step_by(7).take(129).collect();
        let policy = PasswordPolicy::default();
        assert_eq!(
            policy.check(&long, &[]),
            Err(PasswordRefusal::TooLong { max: 128 })
        );
    }

    #[test]
    fn a_second_factor_lowers_the_minimum_to_eight() {
        let policy = PasswordPolicy::with_second_factor();
        assert_eq!(policy.check("mV4#tz9w", &[]), Ok(()));
        assert_eq!(
            policy.check("mV4#tz9", &[]),
            Err(PasswordRefusal::TooShort { min: 8 })
        );
        assert_eq!(
            policy.check("P@ssword", &[]),
            Ok(()),
            "a known limit: letters swapped for symbols are not undone"
        );
    }

    #[test]
    fn a_common_password_is_refused_however_it_is_dressed() {
        for password in [
            "Password123456789",
            "passwordpassword",
            "!!!QWERTY-2026!!!",
            "1q2w3e4r5t6y7u8i9o0p",
            "PalavraPasse12345",
            "mypassword12345",
            "passwordadmin123",
        ] {
            assert_eq!(
                refusal(password),
                Some(PasswordRefusal::Common),
                "{password}"
            );
        }
    }

    #[test]
    fn a_repetition_and_a_run_are_refused() {
        for password in [
            "aaaaaaaaaaaaaaaa",
            "xk7xk7xk7xk7xk7x",
            "123456789012345",
            "987654321098765",
            "abcdefghijklmnop",
            "aaaaaaaaaaaaaaab",
            "1111111111111112",
            "123456789012346",
            "123456789012345!",
            "aaaabbbbccccdddd",
        ] {
            assert_eq!(
                refusal(password),
                Some(PasswordRefusal::Predictable),
                "{password}"
            );
        }
    }

    #[test]
    fn the_name_of_the_account_is_not_a_password() {
        for password in ["Alice1234567890", "ana.silva@2026!!", "2026-ALICE-2026-x"] {
            assert_eq!(
                refusal(password),
                Some(PasswordRefusal::ContainsIdentity),
                "{password}"
            );
        }
    }

    #[test]
    fn an_account_name_without_letters_is_refused_too() {
        let policy = PasswordPolicy::default();
        for (account, password) in [
            ("724923456781934", "724923456781934"),
            ("+244923456789", "+244 923 456 789"),
            ("724923456781934@example.com", "7249-2345-6781-934"),
        ] {
            assert_eq!(
                policy.check(password, &[account]),
                Err(PasswordRefusal::ContainsIdentity),
                "{account}"
            );
        }
        // Somebody else's number, and a password of symbols only, are judged alone.
        assert_eq!(policy.check("724923456781934", &["923000111"]), Ok(()));
        assert_eq!(policy.check("#$%&/()=?*+-_.:;", &["+-"]), Ok(()));
    }

    #[test]
    fn a_product_adds_its_own_refusals() {
        let policy = PasswordPolicy::default().refusing(["Kianda Bank Online"]);
        assert_eq!(
            policy.check("kianda bank online", &[]),
            Err(PasswordRefusal::Common)
        );
    }

    #[test]
    fn a_refusal_never_repeats_the_password() {
        let text = refusal("Password123456789").unwrap().to_string();
        assert!(!text.to_lowercase().contains("123456789"), "{text}");
    }
}
