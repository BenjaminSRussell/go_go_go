//! HTTP helpers: browser header profiles, retry/backoff state, TLS profile names.
pub mod headers;
pub mod retry;
pub mod tls;
pub use headers::{BrowserProfile, HeaderRotator};
pub use retry::{RetryConfig, RetryHandler};
pub use tls::{TlsFingerprinter, TlsProfile};
