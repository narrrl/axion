# syntax=docker/dockerfile:1
FROM rust:1.96-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p psh-server \
 && cp target/release/psh /psh

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /psh /usr/local/bin/psh
ENV PSH_SERVER__LISTEN=0.0.0.0:8080 \
    PSH_STORAGE__DATA_DIR=/data \
    PSH_LOG__FORMAT=json
VOLUME /data
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/psh"]
CMD ["serve"]
