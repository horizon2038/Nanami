// SPDX-License-Identifier: MIT
// Copyright © 2014 Intel Corporation
// Gen8 and Gen9 null render state, adapted from the Intel GPU Tools
// sequences in Linux v6.12 drivers/gpu/drm/i915/gt/gen{8,9}_renderstate.c.
// See the repository LICENSE for the MIT permission notice.
//
// Prime the 3D context once, before snapshotting it. A memory store only
// exercises the command streamer. The degenerate primitive also establishes
// vertex fetch, shader, URB and fixed-function defaults. No user buffers or
// shader addresses are inputs. This page must remain private to the GGTT.

struct Builder<'a> {
    data: &'a mut [u32],
    used: usize,
}

impl Builder<'_> {
    fn word(&mut self, value: u32) {
        self.data[self.used] = value;
        self.used += 1;
    }

    // Length includes the header. All unmentioned fields are zero.
    fn packet(&mut self, opcode: u16, words: usize) -> &mut [u32] {
        let start = self.used;
        self.used += words;
        let packet = &mut self.data[start..self.used];
        packet[0] = (u32::from(opcode) << 16) | (words - 2) as u32;
        packet
    }

    fn pipeline(&mut self, gen8: bool) {
        self.packet(0x7a00, 6)[1] = super::GGTT; // PIPE_CONTROL
        self.word(if gen8 { 0x6904_0000 } else { 0x6904_0300 }); // select 3D
        self.packet(0x7814, 2)[1] = 1 << 26; // WM
        self.packet(0x7820, 12)[3] = 1 << 31; // PS
        self.packet(0x7813, 4)[3] = 0x0200_1808; // SF
        self.packet(0x781f, if gen8 { 4 } else { 6 }); // SBE
        self.packet(0x7851, 11); // SBE_SWIZ
        self.packet(0x7810, 9)[3] = 1 << 16; // VS
        self.packet(0x781b, 9)[7] = 1 << 11; // HS
        self.packet(0x7811, 10); // GS
        self.packet(0x781e, 5); // STREAMOUT
        self.packet(0x781d, if gen8 { 9 } else { 11 }); // DS
        self.packet(0x7812, 4); // CLIP
        self.packet(0x7850, 5); // RASTER
        self.packet(0x781c, 4); // TE
        self.packet(0x780c, 2); // VF
        self.packet(0x7852, 5); // WM_HZ_OP

        // Minimal VS allocation. No tessellation or geometry stage.
        self.packet(0x7830, 2)[1] = (4 << 25) | (1 << 16) | 64;
        for stage in 0x7831..=0x7833 {
            self.packet(stage, 2)[1] = 15 << 25;
        }
        for pool in 0x7919..=0x791b {
            self.packet(pool, 4);
        }
        for push in 0x7912..=0x7916 {
            self.packet(push, 2);
        }
        for constants in [0x7815, 0x7819, 0x781a, 0x7816, 0x7817] {
            self.packet(constants, 11);
        }
        self.packet(0x7849, 3); // VF_INSTANCING
        self.packet(0x784a, 2); // VF_SGVS
        self.packet(0x784b, 2)[1] = 4; // triangle list
        self.packet(0x7917, 3 + 128 * 2)[2] = 128; // empty SO declarations
        for index in 0..4 {
            self.packet(0x7918, 8)[1] = index << 29;
        }
    }

    fn storage(&mut self, base: u32, gen8: bool) {
        const MODIFY: u32 = 1;
        let sba = self.packet(0x6101, if gen8 { 16 } else { 19 });
        // General, surface, dynamic and instruction state share this
        // page. The indirect object base and size are reset to zero.
        for index in [1, 4, 6, 10] {
            sba[index] = base | MODIFY;
        }
        sba[8] = MODIFY;
        for index in [12, 13, 15] {
            sba[index] = super::PAGE as u32 | MODIFY;
        }
        sba[14] = MODIFY;
        self.packet(0x6102, 3); // STATE_SIP
        self.packet(0x7900, 4); // drawing rectangle
        self.packet(0x7805, 8); // depth
        for index in 0..4 {
            self.packet(0x7904, 4)[1] = index << 30; // chroma keys
        }
        self.packet(0x7908, 3); // line stipple
        self.packet(0x790a, 3); // antialiased line parameters
        self.packet(0x7806, 5); // stencil
        self.packet(0x7807, 5); // hierarchical depth
        self.packet(0x7804, 3); // clear parameters
        self.packet(0x7911, 2); // monofilter size
        self.packet(0x780d, 2); // multisample
        self.packet(0x7906, 2); // polygon stipple offset
        self.packet(0x7907, 33); // polygon stipple pattern
        self.packet(0x7902, 17); // sampler palette 0
        self.packet(0x790c, 17); // sampler palette 1
    }

    fn fetch(&mut self, gen8: bool) {
        self.packet(0x780a, 5); // index buffer
        let buffers = self.packet(0x7808, 1 + 33 * 4);
        for (index, buffer) in buffers[1..].chunks_exact_mut(4).enumerate() {
            buffer[0] = (index as u32) << 26 | (1 << 14); // null vertex buffer
        }
        let elements = self.packet(0x7809, 1 + 34 * 2);
        elements[1] = 1 << 25;
        elements[2] = 0x2222_0000; // constant components, no vertex reads
        if !gen8 {
            self.packet(0x7855, 5)[1] = 15; // VF_COMPONENT_PACKING
        }
        self.word(0x680b_0001); // VF_STATISTICS
    }

    fn binding_tables(&mut self) {
        for table in 0x7826..=0x782a {
            self.packet(table, 2);
        }
    }

    fn finish(&mut self, gen8: bool) {
        if gen8 {
            self.binding_tables();
        }
        let cc = self.used;
        self.packet(0x780e, 2); // CC_STATE_POINTERS
        self.packet(0x7824, 2); // BLEND_STATE_POINTERS
        self.packet(0x784f, 2)[1] = (1 << 31) | (1 << 8); // PS_EXTRA
        self.packet(0x784d, 2)[1] = 1 << 30; // PS_BLEND
        for sampler in 0x782b..=0x782f {
            self.packet(sampler, 2);
        }
        self.packet(0x780f, 2); // scissor
        let viewport = self.used;
        self.packet(0x7823, 2); // viewport CC
        self.packet(0x7821, 2); // viewport SF/clip
        if !gen8 {
            self.binding_tables();
        }
        let primitive = self.packet(0x7b00, 7);
        primitive[1] = 4; // triangle list
        primitive[2] = 1; // insufficient vertices to rasterize
        primitive[4] = 1;
        self.word(0x0a << 23); // MI_BATCH_BUFFER_END

        // State pointers are offsets relative to the dynamic base.
        let state = self.used.next_multiple_of(super::CACHE_LINE / 4);
        let bytes = (state * 4) as u32;
        self.data[cc + 1] = bytes | 1;
        self.data[cc + 3] = (bytes + 64) | 1;
        self.data[viewport + 1] = bytes + 160;
        self.data[viewport + 3] = bytes + 192;
        self.data[state + 2..state + 6].fill(1.0f32.to_bits());
        assert!(state + 256 / 4 <= self.data.len());
    }
}

pub(super) fn initialize(data: &mut [u32], base: u32, gen8: bool) {
    assert_eq!(data.len() * 4, super::PAGE);
    assert_eq!(base as usize % super::PAGE, 0);
    data.fill(0);
    let mut state = Builder { data, used: 0 };
    state.pipeline(gen8);
    state.storage(base, gen8);
    state.fetch(gen8);
    state.finish(gen8);
}
