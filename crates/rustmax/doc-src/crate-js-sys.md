Bindings to the JavaScript standard built-in objects.

- Crate [`::js_sys`].
- [docs.rs](https://docs.rs/js-sys)
- [crates.io](https://crates.io/crates/js-sys)
- [GitHub](https://github.com/wasm-bindgen/wasm-bindgen/tree/master/crates/js-sys)

---

`js_sys` provides [`wasm_bindgen`](crate::wasm_bindgen) bindings
for the objects every JavaScript environment has,
browser or not:
[`Array`], [`Object`], [`Promise`], [`Date`], [`Math`],
[`JSON`], [`Reflect`], typed arrays like [`Uint8Array`], and more.
Browser APIs such as the DOM are not here;
they are in the separate `web-sys` crate,
which is not part of `rustmax`.

Its functions are JavaScript calls,
so they only work in a `wasm32-unknown-unknown` module
running under JavaScript,
and they panic if called on other targets.

This crate is part of `rmx-profile-web`.

## Example

```rust,no_run
# use rustmax as rmx;
use rmx::js_sys::{Array, Date, JsString};

let now = Date::now();
let items = Array::new();
items.push(&JsString::from("a").into());
items.push(&JsString::from("b").into());
let joined: String = items.join(",").into();
assert_eq!(joined, "a,b");
assert!(now > 0.0);
```

[`Array`]: crate::js_sys::Array
[`Object`]: crate::js_sys::Object
[`Promise`]: crate::js_sys::Promise
[`Date`]: crate::js_sys::Date
[`Math`]: crate::js_sys::Math
[`JSON`]: crate::js_sys::JSON
[`Reflect`]: crate::js_sys::Reflect
[`Uint8Array`]: crate::js_sys::Uint8Array
