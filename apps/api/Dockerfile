FROM rust:1.89-slim AS builder
WORKDIR /app
COPY Cargo.toml ./
COPY apps/api ./apps/api
ENV CARGO_BUILD_JOBS=1
RUN cargo build --release -p laopy-api

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/laopy-api /usr/local/bin/laopy-api
ENV APP_HOST=0.0.0.0 APP_PORT=8080
EXPOSE 8080
CMD ["laopy-api"]
