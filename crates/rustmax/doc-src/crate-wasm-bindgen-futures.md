Rust futures and JavaScript promises, bridged.

- Crate [`::wasm_bindgen_futures`].
- [docs.rs](https://docs.rs/wasm-bindgen-futures)
- [crates.io](https://crates.io/crates/wasm-bindgen-futures)
- [GitHub](https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/futures)

---

`wasm_bindgen_futures` runs Rust `async` code
on the JavaScript event loop.
[`JsFuture`] turns a JavaScript [`Promise`] into a Rust future,
[`future_to_promise`] turns a Rust future into a `Promise`,
and [`spawn_local`] runs a future to completion in the background
without blocking, the way an async runtime's `spawn` does.
There is no separate executor:
futures are driven by the JavaScript microtask queue.

With this crate, `#[wasm_bindgen]` also accepts `async fn`s,
exporting them to JavaScript as functions returning promises.

Its functions only work in a `wasm32-unknown-unknown` module
running under JavaScript.

This crate is part of `rmx-profile-web`.

## Example

```rust,no_run
# use rustmax as rmx;
use rmx::js_sys::Promise;
use rmx::wasm_bindgen::JsValue;
use rmx::wasm_bindgen_futures::{JsFuture, spawn_local};

spawn_local(async {
    let promise = Promise::resolve(&JsValue::from(42));
    let value = JsFuture::from(promise).await.unwrap();
    assert_eq!(value.as_f64(), Some(42.0));
});
```

[`JsFuture`]: crate::wasm_bindgen_futures::JsFuture
[`Promise`]: crate::js_sys::Promise
[`future_to_promise`]: crate::wasm_bindgen_futures::future_to_promise
[`spawn_local`]: crate::wasm_bindgen_futures::spawn_local
