# winit 0.30.13

Source package from [crates.io](https://crates.io/crates/winit/0.30.13), archive SHA-256 `a6755fa58a9f8350bd1e472d4c3fcc25f824ec358933bba33306d0b63df5978d`.

The local change is in `src/platform_impl/linux/wayland/window/mod.rs`. The monitor lookup skips output proxies bound by other libraries sharing the window's Wayland connection. Without this check, moving an embedded GStreamer player to another output can panic when winit accesses its monitor metadata. Drop the Cargo patch when the winit version in use handles foreign output bindings.
