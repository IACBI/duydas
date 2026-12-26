//! The parts of the Duydaş server: what it keeps in the database (accounts and sessions, invites,
//! roles, channels and messages), the threads that check passwords, [`serve`], which answers the
//! clients, and [`program`], which is what the operator starts.

pub mod account;
pub mod authenticator;
pub mod ban;
mod gateway;
pub mod invite;
mod jobs;
mod keeper;
mod limit;
pub mod manage;
pub mod password;
pub mod program;
pub mod record;
pub mod role;
pub mod serve;
mod settings;
pub mod store;
mod web;
