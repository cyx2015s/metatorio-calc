//! Select one concrete producer and consumer per operation, in catalog order.
//! The game owns the identity of an inventory and decides which conversions
//! are possible. The same match can carry a borrowed recipe, a machine setting,
//! or just () when the caller already holds the current binding.
#![forbid(unsafe_code)]

/// Rank each direction independently. Smaller ranks are preferred and a tie
/// keeps the first witness. Ports from separate operating points may compete
/// for the same side, but their rates must never be added together.
pub struct Ports<R, W = ()> {
    pub producer: Option<(R, W)>,
    pub consumer: Option<(R, W)>,
}

impl<R, W> Default for Ports<R, W> {
    fn default() -> Self {
        Self {
            producer: None,
            consumer: None,
        }
    }
}

impl<R: Ord, W> Ports<R, W> {
    /// Record a declared port when the game has already checked compatibility.
    pub fn output(&mut self, rank: Option<R>, witness: W) {
        prefer(&mut self.producer, rank, witness);
    }

    pub fn input(&mut self, rank: Option<R>, witness: W) {
        prefer(&mut self.consumer, rank, witness);
    }

    /// A positive rate supplies the request. A negative rate consumes it.
    /// In either case the game compares (source, sink), in that order.
    /// Return None for incompatible resources, including distinct inventories.
    ///
    /// ```
    /// use metatorio_recommend::Ports;
    /// // A larger grade may satisfy a smaller one. Prefer the least excess.
    /// let rank = |supply: &u8, need: &u8| supply.checked_sub(*need);
    /// let mut ports = Ports::default();
    /// for (grade, rate, id) in [(6, 1., 1), (4, 2., 2), (4, 3., 3), (2, -1., 4)] {
    ///     ports.flow(&4, &grade, rate, id, rank);
    /// }
    /// assert_eq!(ports.producer, Some((0, 2)));
    /// assert_eq!(ports.consumer, Some((2, 4)));
    /// ```
    pub fn flow<K: ?Sized>(
        &mut self,
        wanted: &K,
        port: &K,
        rate: f64,
        witness: W,
        rank: impl FnOnce(&K, &K) -> Option<R>,
    ) {
        if !rate.is_finite() || rate == 0. {
            return;
        }
        if rate > 0. {
            self.output(rank(port, wanted), witness);
        } else {
            self.input(rank(wanted, port), witness);
        }
    }
}

fn prefer<R: Ord, W>(slot: &mut Option<(R, W)>, rank: Option<R>, witness: W) {
    if let Some(rank) = rank
        && slot.as_ref().is_none_or(|(old, _)| rank < *old)
    {
        *slot = Some((rank, witness));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Offer<R, W = ()> {
    Producer(R, W),
    Consumer(R, W),
    Return,
}

/// One operation may change role with its parameters. Publish each role once,
/// while the first binding that demonstrates it is still available. A gross
/// return is evidence of circulation only if this binding has no net match.
#[derive(Default)]
pub struct Offered {
    producer: bool,
    consumer: bool,
    returned: bool,
}

impl Offered {
    pub fn visit<R, W>(
        &mut self,
        ports: Ports<R, W>,
        returns: bool,
        mut emit: impl FnMut(Offer<R, W>),
    ) {
        if returns && ports.producer.is_none() && ports.consumer.is_none() && !self.returned {
            self.returned = true;
            emit(Offer::Return);
        }
        if let Some((rank, witness)) = ports.producer
            && !self.producer
        {
            self.producer = true;
            emit(Offer::Producer(rank, witness));
        }
        if let Some((rank, witness)) = ports.consumer
            && !self.consumer
        {
            self.consumer = true;
            emit(Offer::Consumer(rank, witness));
        }
    }
}
