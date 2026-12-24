//! The adapter run natively, for tools/test-simulator.py.

fn main() {
    sim::Runner::<simulator::Simulator>::replay();
}
