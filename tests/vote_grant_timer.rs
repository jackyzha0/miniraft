//! Regression test for the election-timeout rule in figure 2 of the raft
//! paper: a server resets its election timer when it grants a vote, not just
//! when it hears from a leader.
//!
//! Without the reset, a voter whose timer is about to lapse can grant a vote
//! and then immediately start its own election in a higher term, disrupting
//! the very candidate it just helped elect. With slow vote/heartbeat delivery
//! this turns into leader churn: the fresh leader gets deposed by its own
//! voter before its first heartbeat ever lands.

use miniraft::log::{App, LogEntry};
use miniraft::rpc::{AppendRequest, VoteRequest, RPC};
use miniraft::server::{RaftConfig, RaftServer};
use std::collections::BTreeSet;

const CFG: RaftConfig = RaftConfig {
    election_timeout: 10,
    election_timeout_jitter: 3,
    heartbeat_interval: 5,
};

struct CountingApp {
    state: u32,
}

impl App<u32, u32> for CountingApp {
    fn transition_fn(&mut self, entry: &LogEntry<u32>) {
        self.state += entry.data;
    }
    fn get_state(&self) -> u32 {
        self.state
    }
}

/// Node 0 in a 3-node cluster, with the other two nodes as peers
fn voter(seed: u64) -> RaftServer<u32, u32> {
    let peers: BTreeSet<_> = [1, 2].into_iter().collect();
    RaftServer::new(
        0,
        peers,
        CFG,
        Some(seed),
        Box::new(CountingApp { state: 0 }),
    )
}

/// A heartbeat from node 1, which leads term 1
fn heartbeat_term1() -> RPC<u32> {
    RPC::AppendRequest(AppendRequest {
        leader_term: 1,
        leader_id: 1,
        leader_last_log_idx: 0,
        leader_last_log_term: 0,
        leader_commit: 0,
        entries: vec![],
    })
}

/// Node 2 asking for votes in term 1 (its request was delayed in transit)
fn vote_request_term1() -> RPC<u32> {
    RPC::VoteRequest(VoteRequest {
        candidate_term: 1,
        candidate_id: 2,
        candidate_last_log_idx: 0,
        candidate_last_log_term: 0,
    })
}

#[test]
fn granting_vote_restarts_election_timer() {
    let seed = 7;

    // calibrate: adopt term 1 from a leader's heartbeat, then count how long
    // until the voter's timer fires on its own
    let mut v = voter(seed);
    v.receive_rpc(&heartbeat_term1());
    assert!(v.is_follower());
    assert_eq!(v.current_term, 1);
    let mut ticks_to_expire = 0;
    while v.is_follower() {
        v.tick();
        ticks_to_expire += 1;
        assert!(ticks_to_expire < 100);
    }
    let min_fresh_timeout = CFG.election_timeout - CFG.election_timeout_jitter;
    assert!(ticks_to_expire >= min_fresh_timeout);

    // replay, but this time a delayed vote request from node 2 arrives one
    // tick before the voter would time out
    let mut v = voter(seed);
    v.receive_rpc(&heartbeat_term1());
    for _ in 0..ticks_to_expire - 1 {
        v.tick();
    }
    let resp = v.receive_rpc(&vote_request_term1());
    let granted = resp
        .iter()
        .any(|(_, rpc)| matches!(rpc, RPC::VoteResponse(vr) if vr.vote_granted));
    assert!(granted, "voter should grant the same-term vote");

    // the grant restarts the timer, so the next candidacy is a full fresh
    // timeout away instead of firing immediately
    for _ in 0..min_fresh_timeout - 1 {
        v.tick();
        assert!(
            v.is_follower(),
            "voter started a new election right after granting a vote"
        );
    }
}
