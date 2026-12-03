# Linux build and test image for the recorder (plan E1). Nothing here touches the host: the
# image holds the Tauri, PulseAudio and ALSA dev libraries, so the PC3 host installs nothing.
# Build it through scripts/docker-run.sh, which passes the host UID/GID.
# clang and libclang-dev are for whisper-rs-sys (bindgen); espeak-ng makes the spoken test clip
# for the transcribe integration test (it has no Tagalog voice, so the test uses `id`).
FROM ubuntu:24.04

ARG DEBIAN_FRONTEND=noninteractive
ARG UID=1000
ARG GID=1000
ARG RUST_VERSION=1.100.1
ARG NODE_VERSION=26.13.0

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential cmake pkg-config curl ca-certificates xz-utils \
        clang libclang-dev espeak-ng \
        libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev \
        libpulse-dev pulseaudio pulseaudio-utils \
        libasound2-dev libasound2-plugins \
        ffmpeg xvfb \
        gcc-mingw-w64-x86-64 \
    && rm -rf /var/lib/apt/lists/*

# Node (tarball from nodejs.org; Node 25+ ships no corepack) and pnpm from npm.
RUN arch="$(uname -m)" \
    && case "$arch" in x86_64) node_arch=x64 ;; aarch64) node_arch=arm64 ;; *) echo "unsupported arch $arch" >&2; exit 1 ;; esac \
    && curl -fsSL "https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-linux-${node_arch}.tar.xz" \
        | tar -xJ -C /usr/local --strip-components=1 \
    && npm install --global pnpm@10

# A non-root user whose ids match the host user, so files written into the mounted worktree stay
# owned by that user. Ubuntu 24.04 ships a default `ubuntu` user at 1000; remove it first.
RUN if id ubuntu >/dev/null 2>&1; then userdel -r ubuntu; fi \
    && groupadd --gid "${GID}" builder \
    && useradd --uid "${UID}" --gid "${GID}" --create-home --shell /bin/bash builder \
    && mkdir -p /cargo /cargo-target /work \
    && chown builder:builder /cargo /cargo-target /work

# Rust: toolchain in /opt (read-only at run time), registry and target cache in named volumes.
# The Windows GNU target (with mingw above) lets `cargo check --target x86_64-pc-windows-gnu`
# compile-check the Windows capture backend here. macOS cannot be checked from Linux.
ENV RUSTUP_HOME=/opt/rustup \
    CARGO_HOME=/opt/cargo
RUN arch="$(uname -m)" \
    && curl -fsSLo /tmp/rustup-init "https://static.rust-lang.org/rustup/dist/${arch}-unknown-linux-gnu/rustup-init" \
    && chmod +x /tmp/rustup-init \
    && /tmp/rustup-init -y --no-modify-path --profile minimal --default-toolchain "${RUST_VERSION}" \
    && rm /tmp/rustup-init \
    && /opt/cargo/bin/rustup target add x86_64-pc-windows-gnu \
    && chmod -R a+rX /opt/rustup /opt/cargo

ENV PATH=/opt/cargo/bin:$PATH \
    CARGO_HOME=/cargo \
    CARGO_TARGET_DIR=/cargo-target \
    HOME=/home/builder

USER builder
WORKDIR /work
CMD ["bash"]
