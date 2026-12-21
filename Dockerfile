# Build the horned-owl sampler (util/horned-sample) as a static binary, so it
# runs on the ROBOT image whatever its C library.
FROM rust:1-alpine AS horned-sample
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY util/horned-sample/ .
RUN cargo build --release --locked

FROM obolibrary/robot:v1.9.8

WORKDIR /tools

# Install system dependencies
RUN apt-get update && \
    apt-get install -y --no-install-recommends \
        git \
        jq \
        python-is-python3 \
        python3 \
        python3-pip \
        python3-venv && \
    apt-get clean && \
    rm -rf /var/lib/apt/lists/*


# Copy the OBO Dashboard source code
COPY requirements.txt .
# The flag 'break-system-packages' is needed to allow installing packages outside the virtual environment in some recent pip versions
RUN python3 -m pip install -r requirements.txt --break-system-packages

# Copy the OBO Dashboard source code
COPY . .

RUN chmod +x obodash

# On PATH, outside build/, so `make clean` (obodash --clean) can't remove it.
# The dashboard uses it instead of building one, so the image needs no cargo.
COPY --from=horned-sample /src/target/release/horned-sample /usr/local/bin/horned-sample
