use alumnus_sync_protocol::MAX_JUMP_HOSTS;
use uuid::Uuid;

pub(super) fn resolve(
    destination: Uuid,
    hosts: &[Uuid],
    mut requirements: impl FnMut(Uuid) -> Option<Vec<Uuid>>,
) -> Result<Vec<Uuid>, Uuid> {
    let mut route = Vec::new();
    expand(hosts, &mut vec![destination], &mut route, &mut requirements)?;
    Ok(route)
}

fn expand(
    hosts: &[Uuid],
    active: &mut Vec<Uuid>,
    route: &mut Vec<Uuid>,
    requirements: &mut impl FnMut(Uuid) -> Option<Vec<Uuid>>,
) -> Result<(), Uuid> {
    let mut next = 0;
    for &host in hosts {
        if active.contains(&host) {
            return Err(host);
        }
        if let Some(index) = route.iter().position(|id| *id == host) {
            if index < next {
                return Err(host);
            }
            next = index + 1;
            continue;
        }
        if active.len() > MAX_JUMP_HOSTS || route.len() >= MAX_JUMP_HOSTS {
            return Err(host);
        }
        let nested = requirements(host).ok_or(host)?;
        active.push(host);
        expand(&nested, active, route, requirements)?;
        active.pop();
        if route.len() >= MAX_JUMP_HOSTS {
            return Err(host);
        }
        route.push(host);
        next = route.len();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combines_nested_hops_with_the_existing_prefix() {
        let [first, second, last] = std::array::from_fn(|_| Uuid::new_v4());
        let requirements = |host| Some(if host == second { vec![first] } else { vec![] });
        assert_eq!(
            resolve(last, &[second], requirements),
            Ok(vec![first, second])
        );
        assert_eq!(
            resolve(last, &[first, second], requirements),
            Ok(vec![first, second])
        );
        assert_eq!(resolve(last, &[second, first], requirements), Err(first));
    }

    #[test]
    fn rejects_nested_cycles_and_unavailable_hosts() {
        let [hop, last] = std::array::from_fn(|_| Uuid::new_v4());
        assert_eq!(resolve(last, &[hop], |_| Some(vec![last])), Err(last));
        assert_eq!(resolve(last, &[hop], |_| None), Err(hop));
    }
}
