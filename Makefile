.PHONY: build typecheck test check dist deploy clean

VERSION  := $(shell node -p "require('./package.json').version")
ZIP_NAME := Prysm-v$(VERSION).zip
MEDIAMTX := build/mediamtx
DECK_USER ?= deck

build:
	pnpm build

typecheck:
	pnpm typecheck

# Needs pytest (`pip install pytest`, or `uv run --with pytest pytest`).
test:
	python3 -m pytest

check: typecheck test

$(MEDIAMTX):
	scripts/fetch-mediamtx.sh $@

dist: build $(MEDIAMTX)
	scripts/package.sh $(ZIP_NAME) $(MEDIAMTX)

# make deploy DECK_IP=192.168.1.50   (installs the zip with install.sh; asks for sudo on the device)
deploy: dist
	@test -n "$(DECK_IP)" || { echo "usage: make deploy DECK_IP=<device ip>"; exit 1; }
	scp $(ZIP_NAME) install.sh $(DECK_USER)@$(DECK_IP):/tmp/
	ssh -t $(DECK_USER)@$(DECK_IP) "PRYSM_ZIP=/tmp/$(ZIP_NAME) bash /tmp/install.sh"

clean:
	rm -rf dist/ build/ *.zip
