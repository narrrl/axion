# syntax=docker/dockerfile:1
FROM rust:1.96-bookworm AS build
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install wasm-bindgen-cli --version 0.2.130 --locked
WORKDIR /src
COPY rust-toolchain.toml .
RUN rustup target add wasm32-unknown-unknown
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    scripts/build-web.sh /web \
 && cargo build --release --locked -p psh-server \
 && cp target/release/psh /psh \
 && mkdir -p /volumes/data /volumes/backups

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /psh /usr/local/bin/psh
COPY --from=build /web /usr/local/share/psh-web
# Owned by the nonroot user, so new named volumes mounted here are writable.
COPY --from=build --chown=65532:65532 /volumes/data /data
COPY --from=build --chown=65532:65532 /volumes/backups /backups
ENV PSH_SERVER__LISTEN=0.0.0.0:8080 \
    PSH_STORAGE__DATA_DIR=/data \
    PSH_SERVER__WEB_ASSETS=/usr/local/share/psh-web \
    PSH_LOG__FORMAT=json
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=10s --start-period=20s CMD ["/usr/local/bin/psh", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/psh"]
CMD ["serve"]
