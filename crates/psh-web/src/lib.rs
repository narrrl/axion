//! Browser client. Proton authentication and decryption run in a Web Worker.

#[cfg(target_arch = "wasm32")]
mod api;
#[cfg(target_arch = "wasm32")]
mod client;
#[cfg(target_arch = "wasm32")]
mod crypto;
