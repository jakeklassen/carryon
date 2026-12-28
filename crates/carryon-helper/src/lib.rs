//! What Carryon does on the machine that has the files.
//!
//! The app starts `carryon-helper` on a host and talks to it over its input
//! and output, so there is no service and no open port. For its own machine
//! the app calls [`work::run`] directly.
//!
//! A helper does one [`Job`] and ends. Either it is the vault, answering
//! [`StoreRequest`]s, or it works on that host's sessions and sends such
//! requests itself, which the app passes to wherever the vault is.

pub mod frame;
pub mod protocol;
pub mod remote_store;
pub mod work;

pub use protocol::{
    Answer, BUILD, Job, Listed, Message, OTHER_VERSION, OtherBranch, PROTOCOL, Place, StoreReply,
    StoreRequest, Task, VERSION,
};
