//! Process-local menu trees. Presentation and ABI conversion live elsewhere.
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Default)]
pub struct MenuItem {
    pub command: u32,
    pub text: String,
    pub submenu: Option<u64>,
    pub separator: bool,
    pub checked: bool,
    pub disabled: u32,
    /// MENUITEMINFO's presentation and application-owned fields.
    pub item_type: u32,
    pub item_data: u64,
    pub checked_bitmap: u64,
    pub unchecked_bitmap: u64,
    pub item_bitmap: u64,
}

#[derive(Default)]
pub struct Menus {
    next: u64,
    menus: HashMap<u64, Vec<MenuItem>>,
}
impl Menus {
    pub fn create(&mut self) -> u64 {
        self.next += 1;
        let handle = 0x0400_0000 + self.next;
        self.menus.insert(handle, Vec::new());
        handle
    }
    pub fn get(&self, handle: u64) -> Option<&[MenuItem]> {
        self.menus.get(&handle).map(Vec::as_slice)
    }
    pub fn item_mut(&mut self, handle: u64, index: usize) -> Option<&mut MenuItem> {
        self.menus.get_mut(&handle)?.get_mut(index)
    }
    pub fn locate(&self, handle: u64, value: u32, position: bool) -> Option<(u64, usize)> {
        if position {
            return self
                .get(handle)?
                .get(value as usize)
                .map(|_| (handle, value as usize));
        }
        let mut todo = vec![handle];
        let mut visited = HashSet::new();
        while let Some(h) = todo.pop() {
            if !visited.insert(h) {
                continue;
            }
            for (i, item) in self.get(h)?.iter().enumerate() {
                if item.submenu.is_none() && item.command == value {
                    return Some((h, i));
                }
                if let Some(submenu) = item.submenu {
                    todo.push(submenu);
                }
            }
        }
        None
    }
    pub fn insert(&mut self, handle: u64, index: usize, item: MenuItem) -> bool {
        let Some(menu) = self.menus.get(&handle) else {
            return false;
        };
        if index > menu.len() {
            return false;
        }
        if let Some(child) = item.submenu {
            // One owner per submenu; reject cycles before modifying the tree.
            if !self.menus.contains_key(&child)
                || self
                    .menus
                    .values()
                    .flatten()
                    .any(|i| i.submenu == Some(child))
            {
                return false;
            }
            let mut todo = vec![child];
            while let Some(h) = todo.pop() {
                if h == handle {
                    return false;
                }
                if let Some(items) = self.get(h) {
                    todo.extend(items.iter().filter_map(|i| i.submenu));
                }
            }
        }
        self.menus.get_mut(&handle).unwrap().insert(index, item);
        true
    }
    pub fn remove(&mut self, handle: u64, index: usize, destroy: bool) -> bool {
        let Some(menu) = self.menus.get_mut(&handle) else {
            return false;
        };
        if index >= menu.len() {
            return false;
        }
        let item = menu.remove(index);
        if destroy {
            if let Some(child) = item.submenu {
                self.destroy(child);
            }
        }
        true
    }
    pub fn destroy(&mut self, handle: u64) -> bool {
        if !self.menus.contains_key(&handle) {
            return false;
        }
        let mut todo = vec![handle];
        while let Some(h) = todo.pop() {
            if let Some(items) = self.menus.remove(&h) {
                todo.extend(items.into_iter().filter_map(|i| i.submenu));
            }
        }
        // Remove references if a caller explicitly destroys an attached submenu.
        for items in self.menus.values_mut() {
            items.retain(|i| i.submenu != Some(handle));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn submenu_ownership_cycles_and_detachment() {
        let mut menus = Menus::default();
        let a = menus.create();
        let b = menus.create();
        let c = menus.create();
        assert!(menus.insert(
            a,
            0,
            MenuItem {
                submenu: Some(b),
                ..Default::default()
            }
        ));
        assert!(!menus.insert(
            b,
            0,
            MenuItem {
                submenu: Some(a),
                ..Default::default()
            }
        ));
        assert!(!menus.insert(
            c,
            0,
            MenuItem {
                submenu: Some(b),
                ..Default::default()
            }
        ));
        assert!(menus.remove(a, 0, false));
        assert!(menus.insert(
            c,
            0,
            MenuItem {
                submenu: Some(b),
                ..Default::default()
            }
        ));
        assert!(menus.destroy(c));
        assert!(menus.get(b).is_none());
        assert!(menus.get(a).is_some());
    }
}
