FROM rust:1.100-slim AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p lasysmm-server

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/lasysmm-server /usr/local/bin/
ENV DATA_DIR=/data
VOLUME /data
EXPOSE 8080
CMD ["lasysmm-server"]
