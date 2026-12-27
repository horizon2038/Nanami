/* Each transport submission runs on the owning service thread. Keep IDLE
 * published, so even a producer racing a dispatch issues its own kick.
 * Consume just one validated snapshot per kick to bound work and permit
 * the server to handle other clients. The head is output, never trusted. */
void vkr_ring_start(struct vkr_ring *ring)
{
   ring->started = true;
   vkr_ring_set_status_bits(ring, VK_RING_STATUS_IDLE_BIT_MESA |
                           (ring->monitor ? VK_RING_STATUS_ALIVE_BIT_MESA : 0));
}

bool vkr_ring_stop(struct vkr_ring *ring)
{
   ring->started = false;
   return true;
}

void vkr_ring_notify(struct vkr_ring *ring)
{
   const uint32_t head = ring->buffer.cur;
   const uint32_t size = vkr_ring_load_tail(ring) - head;
   if (ring->started && size <= ring->buffer.size && !(size % 4)) {
      if (ring->monitor)
         vkr_ring_set_status_bits(ring, VK_RING_STATUS_ALIVE_BIT_MESA);
      if (!size)
         return;
      vkr_ring_read_buffer(ring, ring->cmd, size);
      if (vkr_ring_submit_cmd(ring, ring->cmd, size, head))
         return;
   }
   vkr_ring_set_status_bits(ring, VK_RING_STATUS_FATAL_BIT_MESA);
   vkr_context_set_fatal(ring->dispatch.data);
}
