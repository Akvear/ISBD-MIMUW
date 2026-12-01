# Database image. Build from `projects/` (not `proj3/`), because proj3 depends
# on `../proj2` (klakier) — see the `docker` target in the Makefile.

# --- build ---------------------------------------------------------------
FROM rust:1-bookworm AS build
WORKDIR /src

COPY proj2/ /src/proj2
COPY proj3/ /src/proj3

RUN cargo build --release --locked --manifest-path proj3/Cargo.toml

# --- runtime -------------------------------------------------------------
# Same Debian as the build image, so the binary's glibc matches.
FROM debian:bookworm-slim

COPY --from=build /src/proj3/target/release/klakier-metastore /usr/local/bin/klakier-metastore

ENV DATA_DIR=/var/lib/klakier
VOLUME ${DATA_DIR}

ENV PORT=7777
EXPOSE $PORT

CMD ["/usr/local/bin/klakier-metastore"]