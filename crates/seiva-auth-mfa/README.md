# seiva-auth-mfa

The ADR 0036 second factor: TOTP, one-time recovery codes and step-up.
Data-layer-free and transport-free.

**No cryptographic primitive is written here.** HMAC from `hmac`, the hashes from
`sha1`/`sha2`, base32 from `data-encoding`, constant-time comparison from
`subtle`, the OS CSPRNG from `getrandom`, and recovery-code hashing through a
`CodeHasher` seam the composition root fills with `seiva-auth`'s Argon2id — so a
service that never enrols anyone does not link Argon2.

## What it refuses to get wrong

**The RFC vectors, not self-consistency.** `tests/second_factor.rs` checks the
published RFC 6238 Appendix B values for SHA-1, SHA-256 and eight digits. An
implementation that only agrees with itself agrees with nothing a user's phone
shows.

**A one-time password is one-time.** The verifier accepts a small window of
adjacent steps, because phones drift, and refuses every counter at or below the
last one it accepted. The refusal lives in **two** places — the verifier and the
store's conditional `advance_counter` — and each has a test aimed at it alone,
because removing either one leaves every end-to-end test green.

**The secret is a credential.** Drawn from the OS CSPRNG, returned exactly once
inside the provisioning URI, and stored as a sealed blob. With the `kms` feature
that blob comes from `seiva-kms`'s key ring bound to the organisation and the
subject, so a sealed secret cannot be moved between rows or tenants. Without the
feature the only sealer is `NotSealed`, whose name is the documentation.

**Enrolment confirms before it arms.** `begin_enrolment` stores nothing. A secret
stored before the user proves their app holds it would lock them out of an
account that now demands a code nobody can produce.

**Every caller-facing failure collapses to three answers.** A client is never
told whether a subject is enrolled — that is an account-enumeration oracle — nor
whether a recovery code was unknown or already spent.

## Not built yet

No endpoints, no rate limit wired in (ADR 0015's limiter is the intended front),
no DORM adapter, and no admin surface. ADR 0036's "Implementation status" lists
the rest.
