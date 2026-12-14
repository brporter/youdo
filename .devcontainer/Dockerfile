FROM node:26-trixie-slim AS node
FROM rust:1.99-trixie

COPY --from=node /usr/local/ /usr/local/
RUN apt-get update && apt-get install -y --no-install-recommends gdb procps sudo unzip \
    && rm -rf /var/lib/apt/lists/* \
    && rustup component add rustfmt clippy rust-src \
    && useradd -m -s /bin/bash developer \
    && echo 'developer ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/developer \
    && mkdir -p /workspaces/YouDo/node_modules /workspaces/YouDo/backend/target \
    && chown -R developer:developer /workspaces
USER developer
ENV CARGO_HOME=/home/developer/.cargo
ENV PATH="${CARGO_HOME}/bin:${PATH}"
RUN mkdir -p "$CARGO_HOME/bin" \
    && ln -s /usr/local/cargo/bin/* "$CARGO_HOME/bin/"
WORKDIR /workspaces/YouDo
