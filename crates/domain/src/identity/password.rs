//! Local password policy (§8.21.10); hashing and the HIBP lookup live outside the domain.

use serde::{Deserialize, Serialize};

use super::{PolicyError, within};

/// No password may exceed this many characters, whatever the policy.
pub const MAX_PASSWORD_CHARS: usize = 128;

/// The character-class requirements are optional and off by default (ruling 152); the old
/// `password_policy_require_*` keys of `P/auth/password_policy.py:77-81` map onto them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PasswordPolicy {
    pub min_len: u8,
    pub hibp: bool,
    pub require_lowercase: bool,
    pub require_uppercase: bool,
    pub require_numbers: bool,
    pub require_special_characters: bool,
}

impl Default for PasswordPolicy {
    fn default() -> PasswordPolicy {
        PasswordPolicy {
            min_len: 12,
            hibp: false,
            require_lowercase: false,
            require_uppercase: false,
            require_numbers: false,
            require_special_characters: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum PasswordRejection {
    #[error("password must have at least {min} characters")]
    TooShort { min: u8 },
    #[error("password must have at most 128 characters")]
    TooLong,
    #[error("password must include a lowercase letter")]
    MissingLowercase,
    #[error("password must include an uppercase letter")]
    MissingUppercase,
    #[error("password must include a number")]
    MissingNumber,
    #[error("password must include a special character")]
    MissingSpecialCharacter,
}

pub fn validate_policy(p: &PasswordPolicy) -> Result<(), PolicyError> {
    within((8..=128).contains(&p.min_len), "min_len")
}

/// One character-class requirement: whether the policy requires it, the class test, and the
/// rejection when no character of the candidate is in the class.
type CharClassRule = (bool, fn(char) -> bool, PasswordRejection);

/// Lengths count characters, not bytes. The classes are Unicode-aware like the old policy: a
/// letter or digit of any script is alphanumeric, so only a character that is neither counts as
/// special.
pub fn check_password(p: &PasswordPolicy, candidate: &str) -> Result<(), PasswordRejection> {
    let chars = candidate.chars().count();
    if chars < usize::from(p.min_len) {
        return Err(PasswordRejection::TooShort { min: p.min_len });
    }
    if chars > MAX_PASSWORD_CHARS {
        return Err(PasswordRejection::TooLong);
    }
    let classes: [CharClassRule; 4] = [
        (
            p.require_lowercase,
            char::is_lowercase,
            PasswordRejection::MissingLowercase,
        ),
        (
            p.require_uppercase,
            char::is_uppercase,
            PasswordRejection::MissingUppercase,
        ),
        (
            p.require_numbers,
            char::is_numeric,
            PasswordRejection::MissingNumber,
        ),
        (
            p.require_special_characters,
            |c: char| !c.is_alphanumeric(),
            PasswordRejection::MissingSpecialCharacter,
        ),
    ];
    for (required, member, missing) in classes {
        if required && !candidate.chars().any(member) {
            return Err(missing);
        }
    }
    Ok(())
}

/// The hash a login attempt for an unknown account is checked against, so that every attempt
/// costs one argon2id verification at the current parameters. It is well formed, belongs to no
/// password anyone knows, and its parameters must stay equal to the hasher's current ones.
pub const DUMMY_PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
