FROM rust:1.94-bookworm AS build
WORKDIR /alumnus
RUN cargo install cargo-about --version 0.9.3 --features cli --locked
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY packaging/icons/alumnus-256.png packaging/icons/
RUN cargo build --locked --release -p alumnus-server
COPY packaging/about.toml packaging/licenses.sh packaging/third-party-licenses.hbs packaging/
RUN bash packaging/licenses.sh alumnus-server "$(rustc -vV | sed -n 's/^host: //p')" /alumnus/THIRD-PARTY-LICENSES.txt

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && find /var/lib/apt/lists -mindepth 1 -delete \
    && install -d -o 65532 -g 65532 /var/lib/alumnus
COPY --from=build /alumnus/target/release/alumnus-server /usr/local/bin/alumnus-server
COPY --from=build /alumnus/THIRD-PARTY-LICENSES.txt /usr/share/doc/alumnus-server/THIRD-PARTY-LICENSES.txt
COPY LICENSE-MIT LICENSE-APACHE /usr/share/doc/alumnus-server/
ENV ALUMNUS_LISTEN=0.0.0.0:8080
ENV ALUMNUS_ADMIN_CONFIG=/var/lib/alumnus/oidc.json
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s \
    CMD curl --fail --silent --show-error --max-time 4 "http://127.0.0.1:${ALUMNUS_LISTEN##*:}/health/live" || exit 1
USER 65532:65532
ENTRYPOINT ["alumnus-server"]
