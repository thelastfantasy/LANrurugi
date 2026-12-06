//! Generate LANrurugi's OpenAPI 3.1 document from the server's own route table.
//!
//! The pipeline is five stages, each in its own module:
//!
//! 1. [`scan`] recovers the route table by parsing the API crate's source — axum's `Router` cannot
//!    be asked what was registered, so the source is the source of truth.
//! 2. [`sidecar`] reads this project's OpenAPI fragments (`docs/api/sidecar/`).
//! 3. [`merge`] combines them with the routes, the route scan applied last as the completeness
//!    authority.
//! 4. [`policy`] reads the route policy — the file the server itself enforces — so the document can
//!    state each endpoint's real authentication requirement.
//! 5. [`access_notes`] adds the per-role behaviour notes, which OpenAPI cannot express structurally.
//! 6. [`validate`] gates the result and reports coverage.
//!
//! [`emit`] assembles and serialises the document. See
//! `specs/011-api-docs-site/contracts/docgen-cli.md` for the command-line contract and
//! `specs/011-api-docs-site/contracts/openapi-document.md` for the output's shape.

pub mod access_notes;
pub mod emit;
pub mod merge;
pub mod policy;
pub mod scan;
pub mod sidecar;
pub mod validate;
