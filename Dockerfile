FROM rust:1-trixie AS builder

RUN --mount=type=bind,source=.,target=/app,rw=true \
    --mount=type=cache,target=/usr/local/cargo/registry \
    cd /app && cargo install --path .

FROM debian:trixie AS runner

COPY --from=builder /usr/local/cargo/bin/github-milestone-incrementer /usr/local/bin/github-milestone-incrementer

ENTRYPOINT ["github-milestone-incrementer"]