ARG NODE_IMAGE=node:24-bookworm-slim
ARG BUN_IMAGE=oven/bun:1.4.2
ARG RUST_IMAGE=rust:1.99.1-slim-bookworm

FROM ${BUN_IMAGE} AS bun
FROM --platform=$BUILDPLATFORM ${BUN_IMAGE} AS build-bun

FROM ${NODE_IMAGE} AS base

RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates \
      curl \
      git \
      less \
      openssh-client \
      procps \
      ripgrep && \
    curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg \
      -o /usr/share/keyrings/githubcli-archive-keyring.gpg && \
    chmod go+r /usr/share/keyrings/githubcli-archive-keyring.gpg && \
    echo "deb [arch=$(dpkg --print-architecture) signed-by=/usr/share/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" \
      > /etc/apt/sources.list.d/github-cli.list && \
    apt-get update && \
    apt-get install -y --no-install-recommends gh && \
    rm -rf /var/lib/apt/lists/*

FROM base AS build

COPY --from=bun /usr/local/bin/bun /usr/local/bin/bun
RUN ln -s /usr/local/bin/bun /usr/local/bin/bunx

WORKDIR /app

COPY package.json bun.lock bunfig.toml ./
COPY patches/ patches/
COPY common/package.json common/
COPY server/legacy/server/package.json server/legacy/server/
COPY web/package.json web/
COPY server/legacy/cli/package.json server/legacy/cli/
COPY native/package.json native/
COPY server/legacy/server-agents/interface/package.json server/legacy/server-agents/interface/
COPY server/legacy/server-agents/common/package.json server/legacy/server-agents/common/
COPY server/legacy/server-agents/amp/package.json server/legacy/server-agents/amp/
COPY server/legacy/server-agents/antigravity/package.json server/legacy/server-agents/antigravity/
COPY server/legacy/server-agents/claude/package.json server/legacy/server-agents/claude/
COPY server/legacy/server-agents/codex/package.json server/legacy/server-agents/codex/
COPY server/legacy/server-agents/cursor/package.json server/legacy/server-agents/cursor/
COPY server/legacy/server-agents/direct-anthropic-compatible/package.json server/legacy/server-agents/direct-anthropic-compatible/
COPY server/legacy/server-agents/direct-openai-compatible/package.json server/legacy/server-agents/direct-openai-compatible/
COPY server/legacy/server-agents/direct-openai-responses-compatible/package.json server/legacy/server-agents/direct-openai-responses-compatible/
COPY server/legacy/server-agents/factory/package.json server/legacy/server-agents/factory/
COPY server/legacy/server-agents/opencode/package.json server/legacy/server-agents/opencode/
COPY server/legacy/server-agents/pi/package.json server/legacy/server-agents/pi/
COPY server/legacy/server-agents/shell/package.json server/legacy/server-agents/shell/
COPY server/parity/package.json server/parity/

RUN bun install --frozen-lockfile --filter '!garcon-native'

COPY common/ common/
COPY scripts/ scripts/
COPY web/ web/

# The image needs only the web app; the build's input-hash marker serves source checkouts.
RUN bun run build && rm -f web/build/.garcon-build-input-hash

# Builds on the build platform; the arm64 image's binaries are cross-compiled, not emulated.
FROM --platform=$BUILDPLATFORM ${RUST_IMAGE} AS rust-build

ARG BUILDARCH
ARG TARGETARCH

RUN set -eu; \
    packages=build-essential; \
    if [ "${TARGETARCH}" != "${BUILDARCH}" ]; then \
      if [ "${BUILDARCH}/${TARGETARCH}" != amd64/arm64 ]; then \
        echo "Unsupported Rust cross build from ${BUILDARCH} to ${TARGETARCH}" >&2; \
        exit 1; \
      fi; \
      packages="${packages} gcc-aarch64-linux-gnu libc6-dev-arm64-cross"; \
      rustup target add aarch64-unknown-linux-gnu; \
    fi; \
    apt-get update && apt-get install -y --no-install-recommends ${packages} && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=build-bun /usr/local/bin/bun /usr/local/bin/bun
# Only Rust inputs reach this stage, so its cached layers survive web and TypeScript changes.
COPY package.json ./
COPY server/Cargo.toml server/Cargo.lock server/rust-toolchain.toml server/clippy.toml server/
COPY server/crates/ server/crates/
COPY scripts/rust-packaging.js scripts/web-build-cache.js scripts/
# Builders on small machines pass --build-arg CARGO_BUILD_JOBS=1; unset uses every core.
ARG CARGO_BUILD_JOBS
RUN set -eu; \
    if [ -z "${CARGO_BUILD_JOBS:-}" ]; then unset CARGO_BUILD_JOBS; fi; \
    if [ "${TARGETARCH}" != "${BUILDARCH}" ]; then \
      export CARGO_BUILD_TARGET=aarch64-unknown-linux-gnu \
        CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
        CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
        AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar; \
    fi; \
    bun scripts/rust-packaging.js --binaries-only; \
    rm -rf server/target

FROM base AS runtime

ARG GARCON_UID=1000
ARG GARCON_GID=1000
ARG OPENCODE_VERSION=1.19.6
ARG CODEX_VERSION=0.171.0
ARG PI_VERSION=1.6.0

RUN npm install -g "opencode-ai@${OPENCODE_VERSION}" \
      "@earendil-works/pi-coding-agent@${PI_VERSION}" && npm cache clean --force
RUN set -eu; \
    if [ "${GARCON_UID}" -eq 0 ]; then \
      echo "GARCON_UID must identify a non-root user" >&2; \
      exit 1; \
    fi; \
    if [ "${GARCON_GID}" -eq 0 ]; then \
      echo "GARCON_GID must identify a non-root group" >&2; \
      exit 1; \
    fi; \
    userdel -r node 2>/dev/null || true; \
    runtime_user="$(getent passwd "${GARCON_UID}" | cut -d: -f1)"; \
    if [ -n "${runtime_user}" ]; then \
      echo "GARCON_UID ${GARCON_UID} is already assigned to ${runtime_user}" >&2; \
      exit 1; \
    fi; \
    runtime_group="$(getent group "${GARCON_GID}" | cut -d: -f1)"; \
    if [ -z "${runtime_group}" ]; then \
      runtime_group=garcon; \
      groupadd --gid "${GARCON_GID}" "${runtime_group}"; \
    fi; \
    useradd --create-home --uid "${GARCON_UID}" --gid "${runtime_group}" --shell /bin/bash garcon; \
    install -d -o "${GARCON_UID}" -g "${GARCON_GID}" /projects

ENV HOME=/home/garcon
ENV PATH="${HOME}/.local/bin:${PATH}"
ENV CLAUDE_CONFIG_DIR="${HOME}/.claude"

SHELL ["/bin/bash", "-o", "pipefail", "-c"]

USER garcon

RUN npm install -g --prefix "${HOME}/.local" "@openai/codex@${CODEX_VERSION}" && npm cache clean --force
RUN curl -fsSL https://claude.ai/install.sh | bash
RUN curl -fsSL https://cursor.com/install | bash
RUN curl -fsSL https://ampcode.com/install.sh | bash
RUN curl -fsSL https://app.factory.ai/cli | sh
RUN curl -fsSL https://antigravity.google/cli/install.sh | bash

# Version checks can create native state. Leaves persistent volumes clean and owned by garcon.
RUN codex --version && pi --version && \
    rm -rf \
      "${HOME}/.agents" \
      "${HOME}/.claude" \
      "${HOME}/.claude.json" \
      "${HOME}/.codex" \
      "${HOME}/.config" \
      "${HOME}/.cursor" \
      "${HOME}/.factory" \
      "${HOME}/.garcon" \
      "${HOME}/.gemini" \
      "${HOME}/.local/share/amp" \
      "${HOME}/.local/share/opencode" \
      "${HOME}/.local/state/opencode" \
      "${HOME}/.pi" \
      "${HOME}/.ssh" && \
    mkdir -p \
      "${HOME}/.agents" \
      "${HOME}/.claude" \
      "${HOME}/.codex" \
      "${HOME}/.config/amp" \
      "${HOME}/.config/gh" \
      "${HOME}/.config/git" \
      "${HOME}/.config/opencode" \
      "${HOME}/.cursor" \
      "${HOME}/.factory" \
      "${HOME}/.garcon" \
      "${HOME}/.gemini" \
      "${HOME}/.local/share/amp" \
      "${HOME}/.local/share/opencode" \
      "${HOME}/.local/state/opencode" \
      "${HOME}/.pi" \
      "${HOME}/.ssh" && \
    chmod 700 "${HOME}/.ssh"

USER root
WORKDIR /app

COPY --from=build /app/web/build/ web/build/
COPY --from=rust-build /app/dist/rust/bin/ /usr/local/bin/

RUN printf '%s\n' 'export PATH="$HOME/.local/bin:$PATH"' > /etc/profile.d/garcon-path.sh

ENV CODEX_HOME="${HOME}/.codex"
ENV GARCON_CONFIG_DIR="${HOME}/.garcon"
ENV GARCON_BIND_ADDRESS=0.0.0.0
ENV GARCON_PORT=8080
ENV GARCON_WEB_BUILD_DIR=/app/web/build
ENV GARCON_PROJECT_BASE_DIR=/projects
ENV GIT_CONFIG_GLOBAL="${HOME}/.config/git/config"
ENV PI_CODING_AGENT_DIR="${HOME}/.pi/agent"
ENV PI_TELEMETRY=0
ENV SHELL=/bin/bash

EXPOSE 8080

USER garcon
RUN garcon-cli --help > /dev/null
CMD ["garcon-server"]
