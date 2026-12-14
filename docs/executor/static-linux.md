# Static Linux Executor

The standalone x86-64 Linux executor and its companion `garcon-monty-worker`
ship together as static glibc and musl builds. Prefer glibc on glibc hosts and musl on Alpine. Neither needs Bun or
an ELF loader. It still needs a
compatible Linux kernel and the host tools used by the enabled features: a shell
and a working PTY device for terminals, Git/GH for their services, and any installed
provider CLIs and their own interpreters and libraries. It is not a bundled
controller or a complete worker filesystem. Use the same Garcon release for the
controller and worker.

Static glibc can still load host NSS modules for hostname and account lookup.
The musl executor's own hostname lookup uses `/etc/hosts` and DNS configured through
`/etc/resolv.conf`, not glibc NSS plugins. Use names that resolve through those
sources. If user accounts come from NSS plugins, set `HOME`, `--config-dir`, and
`--project-base-dir` explicitly. Set `GARCON_TERMINAL_SHELL=/bin/sh` if the host has
no Bash or other desired shell. Give executable scripts a shebang. Without one,
Git, GH and provider CLI wrappers fail with an exec format error. For a terminal
shell, musl exits with code 1 while glibc runs the script through `/bin/sh`.
For an internal TLS CA, configure the normal trust inputs, such
as `NODE_EXTRA_CA_CERTS`, rather than disabling verification.

## Build And Copy

On an x86-64 Linux build host, install a C toolchain and binutils. For glibc:

```bash
CARGO_BUILD_JOBS=1 bash scripts/build-linux.sh glibc --executor-only
(cd dist/rust-static-executor && sha256sum --check --strict garcon-executor-linux-x86_64-glibc.sha256 garcon-monty-worker-linux-x86_64-glibc.sha256)
```

For musl, also install `musl-gcc` (Debian's `musl-tools`) and the Rust target:

```bash
rustup target add --toolchain 1.99.1 x86_64-unknown-linux-musl
CARGO_BUILD_JOBS=1 bash scripts/build-linux.sh musl --executor-only
cd dist/rust-static-executor
sha256sum --check --strict garcon-executor-linux-x86_64-musl.sha256 garcon-monty-worker-linux-x86_64-musl.sha256
```

Transfer `garcon-executor-linux-x86_64-<libc>` and `garcon-monty-worker-linux-x86_64-<libc>`
with their individual `.sha256` files. Keep the two executables together without
renaming them. Verify both checksums on the destination and make both files executable.
Releases ship the pair in `garcon-executor-v<version>-linux-x86_64-<libc>.tar.gz`
beside the host bundle.

<a id="owner-smoke-runbook"></a>

## Smoke runbook

The examples use loopback on two ports. For separate hosts, replace the bind
addresses with reachable private interfaces, and use the corresponding private
DNS names or IPs in the advertised URLs. These `ws:` examples are for loopback
or a trusted private network only. For other networks use `wss:` with the
[documented TLS listener or reverse proxy setup](../cli.md#executor-connections).
The URL fragment is a credential; do not put its value in shell history or logs.

On the controller host, start a same-release controller with its web build.
Build that bundle with `bun run build` followed by `bash scripts/build-linux.sh`, or extract a release bundle.
Open the public URL, complete first-run sign-in, and open Executors.
The controller runs the bundle's `garcon-executor` as its Local executor; add
`--without-local-executor` to check a controller that runs chats only on the
remote worker.

```bash
umask 077
mkdir -p "$HOME/tmp"
controller_root=$(mktemp -d "$HOME/tmp/garcon-controller.XXXXXX")
mkdir -p "$controller_root/projects"
GARCON_WEB_BUILD_DIR=/path/to/dist/rust/web/build \
  /path/to/dist/rust/bin/garcon-controller --port 17655 --bind-address 127.0.0.1 \
  --public-url http://127.0.0.1:17655/ --config-dir "$controller_root" \
  --workspace-dir "$controller_root/workspace" --project-base-dir "$controller_root/projects"
```

On the worker host, use a fresh root for **each** direction. Run the worker in
the foreground; use a second shell for credential reveal if needed.

```bash
umask 077
mkdir -p "$HOME/tmp"
worker_root=$(mktemp -d "$HOME/tmp/garcon-worker.XXXXXX")
mkdir -p "$worker_root/projects"
executor=/path/to/garcon-executor-linux-x86_64-musl
export GARCON_TERMINAL_SHELL=/bin/sh
```

**Controller dials.** Start the listener, then run the reveal command in a
second shell with the same `executor` and `worker_root` paths. In Executors,
choose **Controller connects to executor**, enable **Allow connection without
TLS**, and paste the revealed URL from the private file.

```bash
GARCON_CONTROLLER_URL= "$executor" --listen 19781 --bind-address 127.0.0.1 \
  --no-tls --config-dir "$worker_root" --project-base-dir "$worker_root/projects"

# In the second shell, with umask 077:
"$executor" connection-url --config-dir "$worker_root" --no-tls \
  --advertise-url ws://127.0.0.1:19781/executor > "$worker_root/listener-url"
```

**Worker dials.** In Executors, choose **Executor connects to controller**,
enable **Allow connection without TLS**, and copy its generated URL into a
mode-0600 file at `$worker_root/controller-url` on the worker. Start the worker
without `--listen`:

```bash
GARCON_CONTROLLER_URL="$(cat "$worker_root/controller-url")" \
  "$executor" --no-tls --config-dir "$worker_root" --project-base-dir "$worker_root/projects"
```

In each direction, check that primary and Bulk both become ready. Initialize a
small repository under `"$worker_root/projects"` on the worker. Select the
remote executor, list, read, and save a file in that repository, check its Git
status, and open a terminal. Run `pwd` and verify the worker's working directory,
then terminate the terminal.

## Release Verification Checklist

Run from the static packaging commit, which follows the
`fce0b96f3` evidence pin. Use Bun 1.4.3 and a private absolute
`CARGO_TARGET_DIR`. Install fixtures with `bun install --frozen-lockfile` and
`bun install --cwd integration-tests --frozen-lockfile`. Keep the glibc and
musl artifacts from those same sources. Use fresh config roots for each run.
Do not change the product or update goldens to make a check pass.

1. Build and package the musl worker as above. Build the host controller and
   comparison worker with the shipped profile from the repository root:
   `cargo build --locked --profile dist -p garcon-controller -p garcon-executor -p garcon-monty-worker`.
   Stage the test-only probe with `bun scripts/packaged-worker-probe.js`.
   Record the source, toolchain versions, `stat -c %s` size, and SHA-256 of
   both executors.
2. From the checkout root, set
   `static="$PWD/dist/rust-static-executor/garcon-executor-linux-x86_64-musl"`
   and `host="$CARGO_TARGET_DIR/dist"`. Run `file "$static"`, `ldd "$static"`,
   `readelf -hW "$static"`, `readelf -lW "$static"`, and `readelf -dW "$static"`.
   Require x86-64, no `INTERP` program header and no `NEEDED` tag. A static PIE
   may still have a dynamic section. Run the mixed-process smoke with
   `bun scripts/smoke-rust-processes.js "$host" --static-executor "$static"`
   (a terminal shell on PATH runs with a shebang; without it the terminal is
   created and exits at once with code 1, and Git through a shebang-less wrapper
   on PATH fails with an exec format error). Run the ordinary smoke with `"$host"` alone as control.
3. For each of `$host/garcon-executor` and `$static`, run from the checkout root:

   ```bash
   GARCON_TEST_RUST_EXECUTOR_BINARY="$worker" \
     cargo test --locked --release \
     -p garcon-remote-client --test integration -- \
     --ignored remote_client_interop::native_worker_supports_both_dial_directions
   ```

   Both directions must reach primary and Bulk readiness and exercise RPC.
4. For each worker, run from the checkout root:

   ```bash
   (
     unset GARCON_TEST_TRACE_DIR
     export GARCON_TEST_WORKER=rust GARCON_TEST_CONTROLLER=rust
     export GARCON_TEST_RUST_EXECUTOR_BINARY="$worker"
     export GARCON_TEST_RUST_CONTROLLER_BINARY="$host/garcon-controller"
     cd integration-tests
     bun test --max-concurrency=1 \
       tests/server/executor-{files,git,git-concurrency,git-generation,terminals,terminal-pressure}.test.ts
   )
   ```

   Check both named remote directions with unchanged assertions. Compare
   outcomes against the host worker before assigning any difference to musl.
5. Repeat the runbook with both binaries using `localhost` for a hosts-file
   lookup and a service hostname on a private test network with ordinary DNS
   for the dialing worker. Repeat over WSS in both directions using a test CA
   and SAN matching the advertised DNS name. Use a TLS reverse proxy for the
   worker-dials controller endpoint. Verify trust and rejection with/without
   `NODE_EXTRA_CA_CERTS` on the dialer. Compare child PATH resolution using a
   temporary first-on-PATH directory and a shebang-bearing `git` wrapper that
   records an invocation and execs the actual Git. Both workers must pick the
   wrapper for Git status and refuse to run it after you remove the shebang.
6. Copy only the static binary into a disposable `FROM scratch` image with
   `COPY garcon-executor-linux-x86_64-musl /garcon-executor` and
   `ENTRYPOINT ["/garcon-executor"]`. Run `docker run --rm <smoke-image> --help`.
   This proves launch without shared libraries, not the availability of
   child tools; the mixed-process and interop checks cover worker services.
