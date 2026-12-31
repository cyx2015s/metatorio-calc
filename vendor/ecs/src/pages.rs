//! A shared page table over packed rows. The table and the pages have
//! independent ownership so a value edit never copies the key/index pages.
use std::ops::{Index, IndexMut};
use std::sync::{Arc, Weak};

pub(crate) type TableId<T> = Weak<Vec<Arc<Vec<T>>>>;

#[derive(Clone)]
pub(crate) struct Pages<T, const N: usize> {
    pages: Arc<Vec<Arc<Vec<T>>>>,
    len: usize,
}

impl<T, const N: usize> Default for Pages<T, N> {
    fn default() -> Self {
        Self {
            pages: Arc::default(),
            len: 0,
        }
    }
}

impl<T, const N: usize> Pages<T, N> {
    pub fn len(&self) -> usize {
        self.len
    }

    #[cfg(test)]
    pub fn capacity(&self) -> usize {
        self.pages.iter().map(|p| p.capacity()).sum()
    }

    #[inline]
    pub fn get(&self, i: usize) -> Option<&T> {
        self.pages.get(i / N)?.get(i % N)
    }

    pub fn table_id(&self) -> TableId<T> {
        Arc::downgrade(&self.pages)
    }

    pub fn shares_table(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.pages, &other.pages)
    }

    /// Skip unchanged shared pages without inspecting their rows.
    pub fn changed_since<'a>(&'a self, previous: &'a Self) -> impl Iterator<Item = (usize, &'a T)> {
        self.pages
            .iter()
            .enumerate()
            .filter(|(i, page)| !previous.pages.get(*i).is_some_and(|p| Arc::ptr_eq(p, page)))
            .flat_map(|(i, page)| page.iter().enumerate().map(move |(j, x)| (i * N + j, x)))
    }

    pub fn chunks(&self) -> &[Arc<Vec<T>>] {
        &self.pages
    }
}

impl<T, const N: usize> Index<usize> for Pages<T, N> {
    type Output = T;
    #[inline]
    fn index(&self, i: usize) -> &T {
        &self.pages[i / N][i % N]
    }
}

impl<T: Clone, const N: usize> IndexMut<usize> for Pages<T, N> {
    #[inline]
    fn index_mut(&mut self, i: usize) -> &mut T {
        &mut self.page_mut(i / N)[i % N]
    }
}

impl<T: Clone, const N: usize> Pages<T, N> {
    #[inline]
    fn page_mut(&mut self, page: usize) -> &mut Vec<T> {
        Arc::make_mut(&mut Arc::make_mut(&mut self.pages)[page])
    }

    pub fn get_mut(&mut self, i: usize) -> Option<&mut T> {
        (i < self.len).then(|| &mut self[i])
    }

    pub fn push(&mut self, value: T) {
        let pages = Arc::make_mut(&mut self.pages);
        if self.len.is_multiple_of(N) {
            // Start small for uncommon components, allocate once per full page
            // once a column has grown beyond its first page.
            let mut new = Vec::with_capacity(if self.len == 0 { N.min(4) } else { N });
            new.push(value);
            pages.push(Arc::new(new));
        } else {
            Arc::make_mut(pages.last_mut().unwrap()).push(value);
        }
        self.len += 1;
    }

    pub fn pop(&mut self) -> Option<T> {
        let last = self.len.checked_sub(1)?;
        let value = self.page_mut(last / N).pop().unwrap();
        self.len = last;
        if last.is_multiple_of(N) {
            Arc::make_mut(&mut self.pages).truncate(last / N);
        }
        Some(value)
    }

    pub fn prepare_remove(&mut self, i: usize) {
        let pages = Arc::make_mut(&mut self.pages);
        Arc::make_mut(&mut pages[i / N]);
        if i / N != pages.len() - 1 {
            Arc::make_mut(pages.last_mut().unwrap());
        }
    }

    pub fn move_to_back(&mut self, i: usize) {
        let pages = &mut Arc::make_mut(&mut self.pages)[i / N..];
        // Finish all user clones before making the first gap. Every push
        // below fills an existing gap, so no page grows or changes length.
        for page in pages.iter_mut() {
            Arc::make_mut(page);
        }
        let (first, rest) = pages.split_first_mut().unwrap();
        let mut previous = Arc::get_mut(first).unwrap();
        let moved = previous.remove(i % N);
        for page in rest {
            let next = Arc::get_mut(page).unwrap();
            previous.push(next.remove(0));
            previous = next;
        }
        previous.push(moved);
    }

    pub fn swap_remove(&mut self, i: usize) -> T {
        self.prepare_remove(i);
        let value = self.pop().unwrap();
        if i == self.len {
            value
        } else {
            std::mem::replace(&mut self[i], value)
        }
    }

    pub fn grow_to(&mut self, len: usize, value: T)
    where
        T: Copy,
    {
        if self.len >= len {
            return;
        }
        let pages = Arc::make_mut(&mut self.pages);
        while self.len < len {
            if self.len.is_multiple_of(N) {
                pages.push(Arc::new(Vec::with_capacity(N)));
            }
            let n = (len - self.len).min(N - self.len % N);
            let page = Arc::make_mut(pages.last_mut().unwrap());
            page.resize(page.len() + n, value);
            self.len += n;
        }
    }
}
