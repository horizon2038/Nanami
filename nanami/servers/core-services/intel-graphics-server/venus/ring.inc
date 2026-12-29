/* The owning service thread is the only consumer. Keep IDLE published
 * whenever a producer must arrange another wakeup. */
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

static bool nn_dispatch_tail(struct vkr_ring *ring, uint32_t tail)
{
   /* The shared head is output. Only the private cursor is authoritative. */
   const uint32_t head = ring->buffer.cur;
   const uint32_t size = tail - head;
   if (size > ring->buffer.size || size % 4)
      return false;
   if (!size)
      return true;
   vkr_ring_read_buffer(ring, ring->cmd, size);
   return vkr_ring_submit_cmd(ring, ring->cmd, size, head);
}

void vkr_ring_notify(struct vkr_ring *ring)
{
   if (!ring->started)
      goto fatal;
   if (ring->monitor)
      vkr_ring_set_status_bits(ring, VK_RING_STATUS_ALIVE_BIT_MESA);

   const uint32_t tail = vkr_ring_load_tail(ring);
   if (tail == ring->buffer.cur)
      return;

   vkr_ring_unset_status_bits(ring, VK_RING_STATUS_IDLE_BIT_MESA);
   if (!nn_dispatch_tail(ring, tail))
      goto fatal;

   /* Mesa and the native client store tail, then load status (seq_cst).
    * Publish IDLE before the final recheck so every racing publication
    * is either visible here or requests its own kick. Leave IDLE set
    * during this last batch to bound the work done for one client. */
   vkr_ring_set_status_bits(ring, VK_RING_STATUS_IDLE_BIT_MESA);
   if (nn_dispatch_tail(ring, atomic_load_explicit(ring->control.tail, memory_order_seq_cst)))
      return;

fatal:
   vkr_ring_set_status_bits(ring, VK_RING_STATUS_FATAL_BIT_MESA | VK_RING_STATUS_IDLE_BIT_MESA);
   vkr_context_set_fatal(ring->dispatch.data);
}
