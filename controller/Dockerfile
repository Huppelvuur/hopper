# Stage 1: reduce the manifests to what affects dependency resolution.
# The package version changes on every release; normalising it keeps the dependency layer below cached
# (BuildKit keys `COPY --from` on file content, so identical output is a cache hit even though this stage re-ran).
# The lint is relaxed because the dependency layer builds a stub main that uses no dependency.
FROM --platform=$BUILDPLATFORM alpine:3 AS manifest
COPY Cargo.toml Cargo.lock /in/
RUN mkdir /out \
    && awk '!done && /^version = /{print "version = \"0.0.0\""; done=1; next} {print}' /in/Cargo.toml \
       | sed 's/^unused_dependencies = "deny"/unused_dependencies = "allow"/' > /out/Cargo.toml \
    && awk 'flag && /^version = /{print "version = \"0.0.0\""; flag=0; next} /^name = "hv-controller"$/{flag=1} {print}' /in/Cargo.lock > /out/Cargo.lock

# Stage 2: build. No --platform pin: BuildKit runs this stage once per target platform (amd64 and arm64),
# and rust:alpine builds a native musl binary for whichever it runs on.
FROM rust:1-alpine AS build
RUN apk add --no-cache build-base
WORKDIR /src
COPY --from=manifest /out/Cargo.toml /out/Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN touch src/main.rs && cargo build --release --locked

FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=build /src/target/release/hv-controller /hv-controller
ENTRYPOINT ["/hv-controller"]
