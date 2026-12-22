//! The parts of the Duydaş server. So far there is what it keeps in the database (accounts and
//! sessions, channels and messages), and the threads that check passwords.

pub mod account;
pub mod password;
pub mod store;
