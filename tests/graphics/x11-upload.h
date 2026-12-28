// Exercise presentation with changing pixels and a non-trivial row pitch.
// XGetImage observes the server's copy. A GL fence alone cannot prove that
// an asynchronous X11 transfer has finished.
static void check_x11_upload(struct zink_context *ctx) {
    const int sizes[][2] = {{513, 257}, {269, 143}, {SIDE, SIDE}};
    const uint64_t timeout = 3000000000;
    const struct timespec pause = {.tv_nsec = 10000000};
    for (unsigned i = 0; i < sizeof(sizes) / sizeof(sizes[0]); ++i) {
        int width = sizes[i][0], height = sizes[i][1];
        XResizeWindow(ctx->x, ctx->window, width, height);
        uint64_t start = now_ns();
        XWindowAttributes attrs;
        for (;;) {
            check(XGetWindowAttributes(ctx->x, ctx->window, &attrs), "XGetWindowAttributes");
            if (attrs.width == width && attrs.height == height && attrs.map_state == IsViewable)
                break;
            check(now_ns() - start < timeout, "X11 window resize");
            nanosleep(&pause, NULL);
        }
        glViewport(0, 0, width, height);
        for (unsigned frame = 0; frame < 9; ++frame) {
            int left = 1 + (int)frame * 13;
            int top = 1 + (int)frame * 9;
            glDisable(GL_SCISSOR_TEST);
            glClearColor(1, 0, 0, 1);
            glClear(GL_COLOR_BUFFER_BIT);
            glEnable(GL_SCISSOR_TEST);
            glScissor(left, 0, width - left, height - top);
            glClearColor(0, 1, 0, 1);
            glClear(GL_COLOR_BUFFER_BIT);
            glDisable(GL_SCISSOR_TEST);
            swap_window(ctx);
            check(glGetError() == GL_NO_ERROR, "X11 upload draw");
            if (frame != 0 && frame != 8) continue;
            start = now_ns();
            for (;;) {
                XImage *image = XGetImage(ctx->x, ctx->window, 0, 0, width, height, AllPlanes, ZPixmap);
                check(image && image->red_mask == 0xff0000 && image->green_mask == 0xff00,
                      "X11 upload readback");
                int valid = 1;
                for (int y = 0; valid && y < height; ++y) {
                    for (int x = 0; x < width; ++x) {
                        unsigned expected = x < left || y < top ? 0xff0000 : 0x00ff00;
                        if ((XGetPixel(image, x, y) & 0xffffff) != expected) {
                            valid = 0;
                            break;
                        }
                    }
                }
                XDestroyImage(image);
                if (valid) break;
                check(now_ns() - start < timeout, "X11 upload pixels");
                nanosleep(&pause, NULL);
            }
        }
        printf("X11 resize %dx%d first and last frame verified\n", width, height);
    }
}
