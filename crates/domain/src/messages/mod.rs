//! The fields of a `/v1/messages` request the gateway answers itself when the deployment that serves
//! it does not (design §8.18.11): the safeguards classifier and the `context_management` edits.

pub mod context_management;
pub mod safeguards;
