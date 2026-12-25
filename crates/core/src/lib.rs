//! Core library for Random Image Server.
//!
//! This crate contains everything that does not depend on HTTP:
//! JSONC configuration parsing, the SQLite-backed store, image library
//! scanning, per-user random ordering, daily order regeneration and
//! password/session helpers.

pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod order;
pub mod scan;

pub use error::{Error, Result};
