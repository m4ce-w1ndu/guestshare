# make && sudo make install        for everyone
# make && make install PREFIX=~/.local   for you only
PREFIX ?= /usr/local
DESTDIR ?=
BIN ?= target/release/guestshare
NOTICES ?= 
ID = io.github.m4ce_w1ndu.Guestshare
SHARE = $(DESTDIR)$(PREFIX)/share

all:
	cargo build --release --locked

test:
	cargo test --release --locked

install:
	install -Dm755 $(BIN) $(DESTDIR)$(PREFIX)/bin/guestshare
	install -Dm644 LICENSE $(SHARE)/licenses/guestshare/LICENSE
	if [ -f "$(NOTICES)" ]; then install -Dm644 "$(NOTICES)" $(SHARE)/licenses/guestshare/THIRD-PARTY.txt; fi
	install -Dm644 data/$(ID).desktop $(SHARE)/applications/$(ID).desktop
	install -Dm644 data/$(ID).metainfo.xml $(SHARE)/metainfo/$(ID).metainfo.xml
	install -Dm644 data/$(ID).svg $(SHARE)/icons/hicolor/scalable/apps/$(ID).svg
	install -Dm644 ui/icon.png $(SHARE)/icons/hicolor/128x128/apps/$(ID).png
	if [ -z "$(DESTDIR)" ]; then \
	  touch $(SHARE)/icons/hicolor; \
	  gtk-update-icon-cache -qtf $(SHARE)/icons/hicolor 2>/dev/null; \
	  update-desktop-database -q $(SHARE)/applications 2>/dev/null; true; \
	fi

uninstall:
	rm -rf $(SHARE)/licenses/guestshare
	rm -f $(DESTDIR)$(PREFIX)/bin/guestshare $(SHARE)/applications/$(ID).desktop $(SHARE)/metainfo/$(ID).metainfo.xml
	rm -f $(SHARE)/icons/hicolor/scalable/apps/$(ID).svg $(SHARE)/icons/hicolor/128x128/apps/$(ID).png

.PHONY: all test install uninstall
