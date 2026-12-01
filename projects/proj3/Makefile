.PHONY: all test clean docker docker-run pit

IMAGE ?= isbd-mimuw-db:latest
# docker-run: host port, CSV directory mounted as /data, named volume for the database.
HOST_PORT ?= 7777
CSV_DIR ?= $(CURDIR)/tests/data
DB_VOLUME ?= klakier-data

all:
	cargo build --release

test:
	cargo test --bins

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

# Public interface tests (tests/pit.rs) against a fresh container: own name, port and
# volume, so they do not touch `docker-run` data.
PIT_CONTAINER ?= klakier-pit
PIT_PORT ?= 17777
pit: docker
	@docker rm -f $(PIT_CONTAINER) >/dev/null 2>&1 || true
	@docker volume rm $(PIT_CONTAINER)-data >/dev/null 2>&1 || true
	docker run -d --name $(PIT_CONTAINER) -p $(PIT_PORT):7777 \
		-v $(CURDIR)/tests/data:/data:ro \
		-v $(PIT_CONTAINER)-data:/var/lib/klakier \
		$(IMAGE)
	DB_URL=http://localhost:$(PIT_PORT) PIT_CONTAINER=$(PIT_CONTAINER) \
		cargo test --test pit -- --ignored --test-threads=1; \
		status=$$?; \
		docker rm -f $(PIT_CONTAINER) >/dev/null; \
		docker volume rm $(PIT_CONTAINER)-data >/dev/null; \
		exit $$status
