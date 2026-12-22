//! The parts of the Duydaş server: what it keeps in the database (accounts and sessions, channels
//! and messages), the threads that check passwords, and [`serve`], which answers the clients.

pub mod account;
mod gateway;
mod jobs;
mod limit;
pub mod password;
pub mod serve;
pub mod store;
mod web;
