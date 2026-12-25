# The relay as a container image. Build it from the repository root:
#   docker build -f crates/relay-server/Dockerfile -t remote-starter-relay .
FROM rust:1.97.1-slim-trixie@sha256:8e8cf8f7fd54a2d23d5a743b3a03f56e26b6c774276c33fa0595111704ebb15c AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p relay-server

# No shell and no package manager.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
COPY LICENSE THIRD-PARTY.md /licenses/
COPY --from=build /src/target/release/relay-server /relay-server
USER 10000:10000
EXPOSE 4141/udp 8080/tcp
ENTRYPOINT ["/relay-server"]
