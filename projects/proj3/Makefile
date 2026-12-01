.PHONY: all test clean docker docker-run

IMAGE ?= isbd-mimuw-db:latest
# docker-run: host port, CSV directory mounted as /data, named volume for the database.
HOST_PORT ?= 7777
CSV_DIR ?= $(CURDIR)/tests/data
DB_VOLUME ?= klakier-data

all:
	cargo build --release

test:
	cargo test

clean:
	cargo clean

# Context is the parent directory (`projects/`): proj3 depends on ../proj2.
docker:
	docker build -f Dockerfile -t $(IMAGE) ..

# Runs the image in the foreground (Ctrl+C stops it). `--rm` removes the container,
# but tables survive in the named volume $(DB_VOLUME).
docker-run:
	docker run --rm -it -p $(HOST_PORT):7777 \
		-v $(CSV_DIR):/data:ro \
		-v $(DB_VOLUME):/var/lib/klakier \
		$(IMAGE)
