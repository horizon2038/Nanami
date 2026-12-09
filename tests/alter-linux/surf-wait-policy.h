/* A hovered URI hides Surf's title until destination paint is confirmed.
 * That state needs the same bounded paint polling as a matching page title,
 * not the much longer property-event wait used before a title is ready. */
#ifndef NANAMI_SURF_WAIT_POLICY_H
#define NANAMI_SURF_WAIT_POLICY_H
static int surf_waiting_for_paint(int title_matches, int navigation_hover_pending) {
    return title_matches || navigation_hover_pending;
}
#endif
