FROM rust:1.100.1-slim-trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
    git libssl-dev libwayland-dev libxkbcommon-dev pkg-config python3 \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY rust-toolchain.toml ./
RUN rustup target add wasm32-unknown-unknown
COPY Cargo.toml Cargo.lock build.rs ./
COPY scripts/build-web.sh scripts/
COPY assets/redwood.png assets/
COPY native/ native/
COPY web/ web/
RUN scripts/build-web.sh

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libssl3t64 openssh-client tini \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --create-home redwood \
    && install -d -m 0700 -o redwood -g redwood /data
COPY --from=build /src/target/dual/release/redwood /usr/local/bin/redwood
USER redwood
ENV REDWOOD_DATA_DIR=/data
EXPOSE 8080
ENTRYPOINT ["/usr/bin/tini", "--", "redwood", "--serve"]
CMD ["--host", "0.0.0.0", "--port", "8080"]
