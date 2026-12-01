.PHONY: all test clean docker

IMAGE ?= isbd-mimuw-db:latest

all:
	cargo build --release

test:
	cargo test

clean:
	cargo clean

# Context is the parent directory (`projects/`): proj3 depends on ../proj2.
docker:
	docker build -f Dockerfile -t $(IMAGE) ..
