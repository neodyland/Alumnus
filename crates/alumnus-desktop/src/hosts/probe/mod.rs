mod dialog;

use std::{collections::HashSet, time::Duration};

use alumnus_client_core::ssh::probe::Outcome;

use super::{Library, Uuid};

const CONCURRENCY: usize = 6;
const HOST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Status {
    Waiting,
    Probing,
    Done(Outcome),
    Stopped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Deletion {
    Offered { checked: bool },
    Removing,
    Removed,
    NotRemoved,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Group {
    Unreachable,
    Attention,
}

struct ProbeHost {
    library: Library,
    id: Uuid,
    name: String,
    status: Status,
    deletion: Deletion,
}

impl ProbeHost {
    fn new(library: Library, id: Uuid, name: String) -> Self {
        Self {
            library,
            id,
            name,
            status: Status::Waiting,
            deletion: Deletion::Offered { checked: false },
        }
    }

    fn group(&self) -> Option<Group> {
        match self.status {
            Status::Done(Outcome::Unreachable) => Some(Group::Unreachable),
            Status::Done(
                Outcome::JumpHostUnreachable
                | Outcome::NeedsSignIn
                | Outcome::NeedsVerification
                | Outcome::Failed,
            ) => Some(Group::Attention),
            _ => None,
        }
    }

    fn checked(&self) -> bool {
        self.group().is_some() && self.deletion == Deletion::Offered { checked: true }
    }
}

struct ProbeRun {
    hosts: Vec<ProbeHost>,
}

impl ProbeRun {
    fn next_waiting(&mut self) -> Option<usize> {
        let index = self
            .hosts
            .iter()
            .position(|host| host.status == Status::Waiting)?;
        self.hosts[index].status = Status::Probing;
        Some(index)
    }

    fn finish(&mut self, index: usize, outcome: Outcome) -> bool {
        let host = &mut self.hosts[index];
        if host.status != Status::Probing {
            return false;
        }
        host.status = Status::Done(outcome);
        host.deletion = Deletion::Offered {
            checked: outcome == Outcome::Unreachable,
        };
        true
    }

    fn stop(&mut self) {
        for host in &mut self.hosts {
            if matches!(host.status, Status::Waiting | Status::Probing) {
                host.status = Status::Stopped;
            }
        }
    }

    fn completed(&self) -> usize {
        self.hosts
            .iter()
            .filter(|host| !matches!(host.status, Status::Waiting | Status::Probing))
            .count()
    }

    fn is_finished(&self) -> bool {
        self.completed() == self.hosts.len()
    }

    fn detected(&self) -> usize {
        self.hosts
            .iter()
            .filter(|host| matches!(host.status, Status::Done(Outcome::Reached(Some(_)))))
            .count()
    }

    fn checked(&self) -> usize {
        self.hosts.iter().filter(|host| host.checked()).count()
    }

    fn removing(&self) -> bool {
        self.hosts
            .iter()
            .any(|host| host.deletion == Deletion::Removing)
    }

    fn toggle(&mut self, index: usize) {
        if let Deletion::Offered { checked } = &mut self.hosts[index].deletion {
            *checked = !*checked;
        }
    }

    fn begin_removal(&mut self) -> Vec<(Library, HashSet<Uuid>)> {
        let mut batches: Vec<(Library, HashSet<Uuid>)> = Vec::new();
        for host in self.hosts.iter_mut().filter(|host| host.checked()) {
            host.deletion = Deletion::Removing;
            match batches
                .iter_mut()
                .find(|(library, _)| *library == host.library)
            {
                Some((_, ids)) => {
                    ids.insert(host.id);
                }
                None => batches.push((host.library, HashSet::from([host.id]))),
            }
        }
        batches
    }

    fn finish_removal(&mut self, library: Library, removed: Option<&HashSet<Uuid>>) {
        for host in &mut self.hosts {
            if host.library == library && host.deletion == Deletion::Removing {
                host.deletion = if removed.is_some_and(|removed| removed.contains(&host.id)) {
                    Deletion::Removed
                } else {
                    Deletion::NotRemoved
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use alumnus_client_core::ssh::RemotePlatform;

    use super::*;

    fn run(outcomes: &[Outcome]) -> ProbeRun {
        let mut run = ProbeRun {
            hosts: (0..outcomes.len())
                .map(|index| {
                    ProbeHost::new(
                        if index % 2 == 0 {
                            Library::Local
                        } else {
                            Library::Cloud(Uuid::nil())
                        },
                        Uuid::from_u128(index as u128),
                        format!("host-{index}"),
                    )
                })
                .collect(),
        };
        for &outcome in outcomes {
            let index = run.next_waiting().unwrap();
            assert!(run.finish(index, outcome));
        }
        run
    }

    #[test]
    fn only_unreachable_hosts_are_checked_for_deletion() {
        let run = run(&[
            Outcome::Unreachable,
            Outcome::Reached(Some(RemotePlatform::Debian)),
            Outcome::NeedsSignIn,
            Outcome::NeedsVerification,
            Outcome::Failed,
            Outcome::Reached(None),
            Outcome::Unreachable,
            Outcome::JumpHostUnreachable,
        ]);
        assert!(run.is_finished());
        assert_eq!(run.detected(), 1);
        let groups: Vec<_> = run
            .hosts
            .iter()
            .map(|host| (host.group(), host.checked()))
            .collect();
        assert_eq!(
            groups,
            [
                (Some(Group::Unreachable), true),
                (None, false),
                (Some(Group::Attention), false),
                (Some(Group::Attention), false),
                (Some(Group::Attention), false),
                (None, false),
                (Some(Group::Unreachable), true),
                (Some(Group::Attention), false),
            ]
        );
        assert_eq!(run.checked(), 2);
    }

    #[test]
    fn checked_hosts_are_removed_per_library() {
        let mut run = run(&[
            Outcome::Unreachable,
            Outcome::Unreachable,
            Outcome::NeedsSignIn,
            Outcome::Reached(None),
        ]);
        run.toggle(2);
        run.toggle(3);
        let mut batches = run.begin_removal();
        batches.sort_by_key(|(library, _)| *library == Library::Local);
        assert_eq!(
            batches,
            [
                (
                    Library::Cloud(Uuid::nil()),
                    HashSet::from([Uuid::from_u128(1)])
                ),
                (
                    Library::Local,
                    HashSet::from([Uuid::from_u128(0), Uuid::from_u128(2)])
                ),
            ]
        );
        assert!(run.removing());
        run.finish_removal(Library::Local, Some(&HashSet::from([Uuid::from_u128(0)])));
        run.finish_removal(Library::Cloud(Uuid::nil()), None);
        let deletions: Vec<_> = run.hosts.iter().map(|host| host.deletion).collect();
        assert_eq!(
            deletions,
            [
                Deletion::Removed,
                Deletion::NotRemoved,
                Deletion::NotRemoved,
                Deletion::Offered { checked: true },
            ]
        );
        assert!(!run.removing());
    }

    #[test]
    fn stopping_ends_waiting_and_running_probes() {
        let mut run = ProbeRun {
            hosts: (0..3)
                .map(|index| ProbeHost::new(Library::Local, Uuid::from_u128(index), String::new()))
                .collect(),
        };
        let first = run.next_waiting().unwrap();
        let second = run.next_waiting().unwrap();
        assert!(run.finish(first, Outcome::Unreachable));
        assert_eq!(run.completed(), 1);
        run.stop();
        assert!(!run.finish(second, Outcome::Reached(None)));
        let statuses: Vec<_> = run.hosts.iter().map(|host| host.status).collect();
        assert_eq!(
            statuses,
            [
                Status::Done(Outcome::Unreachable),
                Status::Stopped,
                Status::Stopped
            ]
        );
        assert!(run.is_finished());
        assert_eq!(run.next_waiting(), None);
    }
}
