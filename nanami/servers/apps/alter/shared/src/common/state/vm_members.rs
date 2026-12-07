//! Membership changes are confined to install, share, exec-detach and remove.
//! Exit/park/signal state is deliberately NOT cached: consumers recheck it live.
use super::*;

impl Runtime {
    pub fn vm_member_indices(&self, pid: Word) -> vm_member_set::MemberIndices {
        if option_env!("NANAMI_VM_MEMBER_INDEX") != Some("0")
            && self.managed.len() <= VmMembers::CAPACITY
        {
            if let Some(process) = self.managed_process(pid) {
                if !process.vm_members.is_empty() {
                    return process.vm_members.bounded(self.managed.len()).indices();
                }
            }
        }
        // Unknown leaders and unindexed/imported rows must not hide a peer.
        vm_member_set::MemberIndices::Linear(0..self.managed.len())
    }

    fn current_vm_members(&self, index: usize) -> VmMembers {
        let process = &self.managed[index];
        if !process.vm_members.is_empty() {
            return process.vm_members.bounded(self.managed.len());
        }
        let mut members = VmMembers::EMPTY;
        for (index, peer) in self.managed.iter().enumerate() {
            if peer.pid != 0 && peer.vm_group == process.vm_group {
                members = members.with(index);
            }
        }
        members
    }

    fn can_update_vm_members(&mut self) -> bool {
        if option_env!("NANAMI_VM_MEMBER_INDEX") == Some("0") {
            return false;
        }
        if self.managed.len() > VmMembers::CAPACITY {
            // If a larger table is later shrunk, no old partial set survives.
            for process in &mut self.managed {
                process.vm_members = VmMembers::EMPTY;
            }
            return false;
        }
        true
    }

    /// Call before discarding this row or changing its VM identity.
    pub(super) fn forget_vm_member(&mut self, index: usize) {
        if !self.can_update_vm_members() {
            return;
        }
        let group = self.managed[index].vm_group;
        let remaining = self.current_vm_members(index).without(index);
        for peer in remaining.indices() {
            if self.managed[peer].pid != 0 && self.managed[peer].vm_group == group {
                self.managed[peer].vm_members = remaining;
            }
        }
        self.managed[index].vm_members = VmMembers::EMPTY;
    }

    pub(super) fn share_vm_members(&mut self, parent: usize, child: usize) {
        self.forget_vm_member(child);
        self.managed[child].vm_group = self.managed[parent].vm_group;
        if !self.can_update_vm_members() {
            return;
        }
        let group = self.managed[parent].vm_group;
        let joined = self.current_vm_members(parent).with(child);
        for index in joined.indices() {
            if self.managed[index].pid != 0 && self.managed[index].vm_group == group {
                self.managed[index].vm_members = joined;
            }
        }
    }

    // Native exec preflight already rejects the VM owner's exec while another
    // row retains that VM. The fresh pid-keyed group cannot collide with it.
    pub(super) fn detach_vm_member(&mut self, index: usize) {
        self.forget_vm_member(index);
        self.managed[index].vm_group = self.managed[index].pid;
        if self.can_update_vm_members() {
            self.managed[index].vm_members = VmMembers::singleton(index);
        }
    }
}
