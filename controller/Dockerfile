FROM --platform=linux/amd64 rust:1-alpine AS build
RUN apk add --no-cache build-base
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
# Dependency-caching layer: the stub main uses no dependency, so relax the unused-dependency lint for this layer only.
RUN sed -i 's/^unused_dependencies = "deny"/unused_dependencies = "allow"/' Cargo.toml \
    && mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src
COPY Cargo.toml ./
COPY src ./src
RUN touch src/main.rs && cargo build --release --locked

FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=build /src/target/release/hv-controller /hv-controller
ENTRYPOINT ["/hv-controller"]
