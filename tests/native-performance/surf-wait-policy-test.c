/* Deterministic observer policy checks; no guest timing or X server needed. */
#include <assert.h>
#include "../alter-linux/surf-wait-policy.h"

int main(void) {
    assert(!surf_waiting_for_paint(0, 0));
    assert(surf_waiting_for_paint(1, 0));
    assert(surf_waiting_for_paint(0, 1));
    assert(surf_waiting_for_paint(1, 1));
    /* No title event is required while hovering: a destination painted after
     * the first failed sample must get another check at the paint cadence. */
    int title = 0, hover = 1, elapsed = 0, checks = 0;
    while (hover) {
        ++checks;
        if (elapsed >= 37) {
            hover = 0; /* Only independently confirmed pixels allow leave. */
        } else {
            elapsed += surf_waiting_for_paint(title, hover) ? 20 : 1000;
        }
    }
    assert(elapsed == 40 && checks == 3);
    /* After pointer leave, retain the exact-title/property-event gate. */
    assert(!surf_waiting_for_paint(title, hover));
    title = 1;
    assert(surf_waiting_for_paint(title, hover));
    return 0;
}
