//! Linking another computer as the same person (SPEC §4.4). The new
//! computer saves a request, the main one answers it, and the new one
//! takes the answer in. They are never both needed at once.

pub mod copies;
pub mod fetch;
pub mod files;
pub mod main_side;
pub mod new_side;
pub mod places;
