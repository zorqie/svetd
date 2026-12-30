# SvetD Verified Bug Fixes

This document records significant, verified bug fixes in `svetd`.

---

## 1. Ableton Link (`rusty_link`) Windows MSVC UDP Socket Handle Leak

- **Problem:**
  - Leaving `svetd` running idle overnight (~8–9 hours) caused shutdown (`Ctrl-C` or `End Process`) to stall for several minutes while `svetd.exe` remained in Task Manager burning ~1 full logical core (~8% CPU on a 12-thread CPU) with Resource Monitor reporting *"waiting for some network I/O"*.
  - Long runs also coincided with system audio interference that cleared immediately once `svetd` exited, even though user-space RAM usage stayed small.

- **Root Cause:**
  - Memory dump analysis of a ~8h 44m idle run revealed **43,103 live, unclosed OS UDP socket handles** (including **6,195 pending overlapped `WSARecvFrom` IRPs**) accumulated inside Ableton Link's ASIO socket list (`ableton::platforms::link_asio_1_36_0::Socket<512>::Impl`), all stuck at `std::shared_ptr` refcount `uses = 1`.
  - `rusty_link` (`0.4.8`) builds Ableton Link's C++ library via `cmake-rs`, which passes `-DCMAKE_CXX_FLAGS= -nologo -MD -Brepro -W0` on MSVC — overriding CMake's default `/EHsc` flag and emitting MSVC `warning C4530: C++ exception handler used, but unwind semantics are not enabled. Specify /EHsc`.
  - Without `/EHsc`, `try`/`catch` in Ableton Link's `PeerGateways` catches `asio::system_error`, **but MSVC omits destructor calls during stack unwinding**, abandoning local `std::shared_ptr<Socket::Impl>` objects without closing their OS handles.
  - Every 5 seconds, Link's Windows `ScanIpIfAddrs` enumerates disconnected adapters (APIPA `169.254.x.x` and unusable link-local IPv6 interfaces); gateway initialization throws and retries on the next scan, permanently leaking ~7 open UDP socket handles every 5 seconds. On exit, Windows kernel teardown (`ObKillProcess`) had to close tens of thousands of Winsock handles and cancel thousands of pending IRPs one by one on the last surviving thread.
  - *(Linux / Raspberry Pi / macOS are unaffected because GCC and Clang enable C++ exception unwinding by default.)*

- **Fix:**
  - Added [`.cargo/config.toml`](../.cargo/config.toml) with target-scoped MSVC flags (no-op on non-MSVC targets, no fork of `rusty_link` required):
    ```toml
    [env]
    CXXFLAGS_x86_64_pc_windows_msvc = "/EHsc"
    CXXFLAGS_aarch64_pc_windows_msvc = "/EHsc"
    ```
  - Rebuilt `rusty_link` cleanly (`cargo clean -p rusty_link && cargo build`) so existing pre-fix CMake build directories pick up `/EHsc`.

- **Verification:**
  - Confirmed `rusty_link` CMake build logs pass `/EHsc` in `CMAKE_CXX_FLAGS` / `CMAKE_CXX_FLAGS_DEBUG` with zero `C4530` warnings.
  - Verified live `svetd.exe` `HandleCount` stayed flat at `290` across 4 consecutive 5-second Ableton Link scan cycles (`t = 2s..22s`), and `quit` exited cleanly in `~152 ms` (exit code `0`).
  - All 202 unit tests pass (`cargo test`).
