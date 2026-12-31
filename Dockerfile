# ==========================================
# Stage 1: Build the Rust application
# ==========================================
# Edition 2024 requires Rust 1.85 or newer
# Same Debian as the runtime image below: a binary built on a newer one needs a newer glibc
# and would not start.
FROM rust:1-bookworm AS builder

# Install build dependencies (needed for some crates that compile C bindings or OpenSSL)
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# 1. Copy only the manifests first
COPY Cargo.toml Cargo.lock ./

# 2. Create dummy source files to trick Cargo into downloading dependencies
# (and the bot tools in src/bin/, which Cargo.toml names even though this image never builds them)
RUN mkdir -p src/bin && \
    echo "fn main() {}" > src/main.rs && \
    echo "fn main() {}" > src/bin/arena.rs && \
    echo "fn main() {}" > src/bin/ladder.rs && \
    echo "fn main() {}" > src/bin/play.rs && \
    echo "fn main() {}" > src/bin/train.rs && \
    echo "" > src/lib.rs

# 3. Build the server's dependencies (cached unless Cargo.toml changes). The bot tools and
#    their `lab` feature stay out of the image.
RUN cargo build --release --locked --bin topo

# 4. Remove dummy files and copy the actual source code
RUN rm -rf src
COPY src ./src
# Built into the program, which brings the database up to date when it starts
COPY migrations ./migrations

# 5. Touch the source files to ensure Cargo rebuilds your actual code
RUN touch src/main.rs src/lib.rs

# 6. Build the final application binary. /health reports the commit it came from.
ARG GIT_SHA=""
ENV GIT_SHA=$GIT_SHA
RUN cargo build --release --locked --bin topo


# ==========================================
# Stage 2: Create the minimal runtime image
# ==========================================
FROM debian:bookworm-slim

# Install runtime dependencies (ca-certificates: to check who we talk to when logging in
# with Google)
RUN apt-get update && apt-get install -y \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Copy the compiled binary from the builder stage
COPY --from=builder /app/target/release/topo /app/topo

# Expose the default Actix-web port
EXPOSE 8080

# Set default environment variables
ENV RUST_LOG=info

# Not as root: a hole in the server should not own the container
RUN useradd --system --no-create-home topo
USER topo

# Run the binary
CMD ["/app/topo"]