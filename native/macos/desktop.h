#ifndef CUTTLEFISH_DESKTOP_H
#define CUTTLEFISH_DESKTOP_H

#include <stdbool.h>

// AppKit termination (including Dock > Quit) must go through the client.
bool sr_desktop_install(void (*request_quit)(void));
void sr_desktop_uninstall(void);

#endif
