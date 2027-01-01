/* Common PTY host. Each binary selects its own transport
 * and child launch policy at compile time. */
#include "relay.h"

#ifdef PICO_LOCAL
static volatile sig_atomic_t stopping;
#else
static volatile sig_atomic_t stopping, resized;
#endif
static struct sockaddr_un addr = { .sun_family = AF_UNIX };
#ifndef PICO_LOCAL
static struct ticket tickets[SLOTS];
#endif
static struct peer peers[PEERS];
static unsigned char output[PEERS][OUTPUT];
static struct session sessions[SLOTS];
static uint64_t focus;

static void detach(int p);
static void reply(int p,char code);

#include "events.inc"
#include "runtime.inc"
#ifndef PICO_LOCAL
#include "credentials.inc"
#endif
#include "screen.inc"
#ifdef PICO_LOCAL
#include "stream.inc"
#endif
#include "session.inc"
#include "protocol.inc"
#include "daemon.inc"
