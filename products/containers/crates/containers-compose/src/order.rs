use crate::refusal::{Place, Refusal, Refusals, Why};
use crate::stack::Service;

pub(crate) fn start_order(
    services: &[Service],
    refusals: &mut Refusals,
    clear: &mut [bool],
) -> Vec<String> {
    let position = |name: &str| services.iter().position(|service| service.name == name);
    let edges: Vec<Vec<(usize, usize)>> = services
        .iter()
        .map(|service| {
            service
                .depends_on
                .iter()
                .filter_map(|dependency| Some((position(&dependency.service)?, dependency.line)))
                .collect()
        })
        .collect();
    let mut placed = vec![false; services.len()];
    let mut order = Vec::new();
    while order.len() < services.len() {
        let next = (0..services.len()).find(|index| {
            !placed[*index] && edges[*index].iter().all(|(target, _)| placed[*target])
        });
        if let Some(index) = next {
            placed[index] = true;
            order.push(services[index].name.clone());
            continue;
        }
        let circle = find_circle(&edges, &placed);
        let names: Vec<&str> = circle
            .iter()
            .map(|(index, _)| services[*index].name.as_str())
            .chain(
                circle
                    .first()
                    .map(|(index, _)| services[*index].name.as_str()),
            )
            .collect();
        let lines: Vec<String> = circle.iter().map(|(_, line)| line.to_string()).collect();
        let at = Place {
            line: circle.iter().map(|(_, line)| *line).min().unwrap_or(1),
            column: 1,
        };
        refusals.push(
            Refusal::new(at, Why::DependencyLoop)
                .with("services", names.join(", "))
                .with("lines", lines.join(", ")),
        );
        for (index, _) in circle {
            clear[index] = false;
            placed[index] = true;
            order.push(services[index].name.clone());
        }
    }
    order
}

fn find_circle(edges: &[Vec<(usize, usize)>], placed: &[bool]) -> Vec<(usize, usize)> {
    let mut path: Vec<(usize, usize)> = Vec::new();
    let mut current = placed.iter().position(|placed| !placed).unwrap_or(0);
    loop {
        if let Some(start) = path.iter().position(|(index, _)| *index == current) {
            return path.split_off(start);
        }
        let Some((next, line)) = edges[current].iter().find(|(target, _)| !placed[*target]) else {
            return vec![(current, 1)];
        };
        path.push((current, *line));
        current = *next;
    }
}
