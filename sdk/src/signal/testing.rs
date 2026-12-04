use super::{Answer, Need, Poll, Reading, SignalSource};

const MAX_ROUNDS: usize = 3;

/// Run a tick with canned answers. The source can request three batches before it must finish.
pub fn run<S: SignalSource>(
    source: &mut S,
    now_ms: u64,
    mut answer: impl FnMut(&Need) -> Answer,
) -> Result<Option<Reading>, String> {
    let mut answers = Vec::new();
    for round in 0..=MAX_ROUNDS {
        match source.poll(now_ms, &answers)? {
            Poll::Need(needs) if round < MAX_ROUNDS => {
                answers = needs.iter().map(&mut answer).collect();
            }
            Poll::Need(_) => break,
            Poll::Reading(reading) => return Ok(Some(reading)),
            Poll::Nothing => return Ok(None),
        }
    }
    Err(format!("more than {MAX_ROUNDS} rounds"))
}
