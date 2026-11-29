//! `walgreens`: a Walgreens pharmacy account's own records (prescription
//! fills and immunizations), for the household medical-records system
//! (health-records/v1).

pub mod app;
pub mod auth;
pub mod cli;
pub mod fsutil;
pub mod http;
pub mod read;
pub mod records;
pub mod session;
pub mod signin;
pub mod site;
pub mod source;
pub mod time;
pub mod wag;
