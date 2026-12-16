FROM rust:1.85-slim AS builder
WORKDIR /app
COPY . .
RUN cargo build --release -p rsukt-server \
 && ./target/release/rsukt-server --train

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/rsukt-server /usr/local/bin/rsukt-server
COPY --from=builder /app/models /app/models
ENV HOST=0.0.0.0 PORT=8080 ENVIRONMENT=production
EXPOSE 8080
CMD ["rsukt-server"]
