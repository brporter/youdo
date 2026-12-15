# syntax=docker/dockerfile:1
FROM --platform=$BUILDPLATFORM node:26-bookworm-slim AS frontend
WORKDIR /build
COPY package.json package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci
COPY index.html ./
COPY src ./src
ARG VITE_YOUDO_HIDDEN_SYNC_BACKOFF=0
RUN npm run build

FROM --platform=$BUILDPLATFORM rust:1.99-slim-trixie AS backend
ARG TARGETARCH
WORKDIR /build
RUN case "$TARGETARCH" in \
      amd64) target=x86_64-unknown-linux-gnu; compiler=gcc-x86-64-linux-gnu; libc=libc6-dev-amd64-cross ;; \
      arm64) target=aarch64-unknown-linux-gnu; compiler=gcc-aarch64-linux-gnu; libc=libc6-dev-arm64-cross ;; \
      *) exit 1 ;; \
    esac \
    && if [ "$target" != "$(rustc -vV | sed -n 's/^host: //p')" ]; then \
      apt-get update && apt-get install -y --no-install-recommends "$compiler" "$libc" \
      && rm -rf /var/lib/apt/lists/*; \
    fi \
    && rustup target add "$target" && printf '%s\n' "$target" > /target-triple
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
COPY backend/Cargo.toml backend/Cargo.lock backend/build.rs ./
COPY backend/src ./src
COPY backend/migrations ./migrations
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target \
    target="$(cat /target-triple)" \
    && cargo build --release --locked --target "$target" \
    && cp "target/$target/release/youdo-server" /youdo-server

FROM debian:trixie-slim
ARG YOUDO_REVISION=unknown
LABEL org.opencontainers.image.revision=$YOUDO_REVISION
ENV YOUDO_REVISION=$YOUDO_REVISION
COPY --from=backend /youdo-server /usr/local/bin/youdo-server
COPY --from=frontend /build/dist /srv/youdo
ENV YOUDO_BIND=0.0.0.0:8080 YOUDO_WEB_ROOT=/srv/youdo
EXPOSE 8080
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/youdo-server"]
