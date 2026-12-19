# webview2-com-sys
This crate implements unsafe Rust bindings for the [WebView2](https://aka.ms/webview2) COM APIs using the [Windows](https://github.com/microsoft/windows-rs) crate.

## Getting Started
This crate has a friendlier wrapper in [webview2-com](https://crates.io/crates/webview2-com).

## RefBoard vendored changes (v0.39.1)

RefBoard ships a single executable and cannot rely on `WebView2Loader.dll`
being present next to it. This copy embeds Microsoft's official x64
`WebView2Loader.dll` and resolves its five entry points at runtime with
`GetProcAddress` (`src/loader.rs`). On first use it extracts the loader to
`%LOCALAPPDATA%\RefBoard\Runtime\WebView2Loader-0.39.1.dll` (or, when a compatible DLL
is already beside the executable, loads that one).

`src/bindings.rs` only changes the five generated loader calls to route through
`crate::loader`; the generated COM interfaces and the rest of the API are
unchanged. The original `WebView2LoaderStatic.lib` is no longer needed, which
also avoids MSVC C++ runtime dependencies with the GNU toolchain.
