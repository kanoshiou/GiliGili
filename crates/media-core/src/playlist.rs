use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Order {
    Forward,
    Reverse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EndBehavior {
    Stop,
    Advance,
    RepeatCurrent,
    RepeatList,
    Related,
}

#[derive(Clone)]
pub struct Playlist<T> {
    entries: Vec<T>,
    current_index: usize,
    order: Order,
}

impl<T> Playlist<T> {
    pub fn single(entry: T, order: Order) -> Self {
        Self { entries: vec![entry], current_index: 0, order }
    }

    pub fn new(entries: Vec<T>, start_index: usize, order: Order) -> Option<Self> {
        if start_index >= entries.len() {
            return None;
        }

        Some(Self { entries, current_index: start_index, order })
    }

    pub fn entries(&self) -> &[T] {
        &self.entries
    }

    pub fn current(&self) -> &T {
        &self.entries[self.current_index]
    }

    pub fn current_index(&self) -> usize {
        self.current_index
    }

    pub fn order(&self) -> Order {
        self.order
    }

    pub fn set_order(&mut self, order: Order) {
        self.order = order;
    }

    pub fn append(&mut self, entry: T) {
        match self.order {
            Order::Forward => self.entries.push(entry),
            Order::Reverse => {
                self.entries.insert(0, entry);
                self.current_index += 1;
            }
        }
    }

    pub fn select(&mut self, index: usize) -> Option<&T> {
        let entry = self.entries.get(index)?;
        self.current_index = index;
        Some(entry)
    }

    pub fn next_index(&self) -> Option<usize> {
        self.step_index(self.order)
    }

    pub fn previous_index(&self) -> Option<usize> {
        let previous_direction = match self.order {
            Order::Forward => Order::Reverse,
            Order::Reverse => Order::Forward,
        };
        self.step_index(previous_direction)
    }

    pub fn next_item(&mut self) -> Option<&T> {
        self.select(self.next_index()?)
    }

    pub fn previous_item(&mut self) -> Option<&T> {
        self.select(self.previous_index()?)
    }

    pub fn finished_index(&self, behavior: EndBehavior) -> Option<usize> {
        match behavior {
            EndBehavior::Stop => None,
            EndBehavior::Advance | EndBehavior::Related => self.next_index(),
            EndBehavior::RepeatCurrent => Some(self.current_index),
            EndBehavior::RepeatList => Some(self.next_index().unwrap_or(match self.order {
                Order::Forward => 0,
                Order::Reverse => self.entries.len() - 1,
            })),
        }
    }

    pub fn on_finished(&mut self, behavior: EndBehavior) -> Option<&T> {
        self.select(self.finished_index(behavior)?)
    }

    fn step_index(&self, direction: Order) -> Option<usize> {
        match direction {
            Order::Forward => {
                let next_index = self.current_index + 1;
                (next_index < self.entries.len()).then_some(next_index)
            }
            Order::Reverse => self.current_index.checked_sub(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{EndBehavior, Order, Playlist};

    #[test]
    fn appending_keeps_the_current_duplicate_and_plays_after_existing_items() {
        for order in [Order::Forward, Order::Reverse] {
            let mut queue = Playlist::new(vec!["video", "video", "video"], 1, order).unwrap();

            queue.append("recommendation");

            assert_eq!(queue.order(), order);
            assert_eq!(queue.current(), &"video");
            assert_eq!(queue.previous_item(), Some(&"video"));
            assert_eq!(queue.on_finished(EndBehavior::Advance), Some(&"video"));
            assert_eq!(queue.on_finished(EndBehavior::Advance), Some(&"video"));
            assert_eq!(queue.on_finished(EndBehavior::Advance), Some(&"recommendation"));
            assert_eq!(queue.on_finished(EndBehavior::Advance), None);
        }
    }
}
