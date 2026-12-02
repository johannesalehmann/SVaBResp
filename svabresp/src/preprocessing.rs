use crate::grouping::StateIdx;
use crate::scheduler::{ChoiceIdx, PartialScheduler};
use prism_model_builder::To1;
use probabilistic_model_algorithms::state_description::StateDescription;
use probabilistic_model_algorithms::value_iteration::{NonDeterminism, optimistic_value_iteration};
use probabilistic_models::DefaultIx;
use probabilistic_models::traits::{ReadAtomicPropositions, ReadPredecessors, ReadStateSpace};
use tiny_pmc::CheckerOptions;

pub fn potentially_responsible_states<M: ReadStateSpace<Ix = DefaultIx>>(
    model: &M,
) -> To1<StateIdx, bool> {
    To1::with_entries(
        model
            .states()
            .into_iter()
            .map(|state| model.choices_of_state(state).len() >= 2)
            .collect::<Vec<_>>(),
    )
}

pub fn potentially_responsible_states_advanced<M>(
    model: &M,
    initial: StateIdx,
    goal: &StateDescription<M>,
    scheduler: Option<&PartialScheduler>,
) -> To1<StateIdx, bool>
where
    M: ReadStateSpace<Ix = DefaultIx> + ReadPredecessors + ReadAtomicPropositions,
{
    let options = CheckerOptions::default();
    let p_min = optimistic_value_iteration(
        model,
        goal,
        NonDeterminism::Minimise,
        options.value_iteration_config(),
    );
    let p_max = optimistic_value_iteration(
        model,
        goal,
        NonDeterminism::Maximise,
        options.value_iteration_config(),
    );

    let tolerance = 2.0 * options.eps;
    let determined = To1::with_entries(
        (p_min.iter().zip(p_max.iter()))
            .map(|(&min, &max)| max - min <= tolerance)
            .collect::<Vec<_>>(),
    );
    let suboptimal_choices = suboptimal_actions(model, &p_min, &p_max, scheduler, tolerance);
    let reachable = reachable(model, initial, &suboptimal_choices, &determined);
    To1::with_entries(
        model
            .states()
            .into_iter()
            .map(|state| {
                let optimal_choices = (model.choices_of_state(state).into_iter())
                    .filter(|&choice| !suboptimal_choices[choice])
                    .count();
                reachable[state] && !determined[state] && optimal_choices >= 2
            })
            .collect::<Vec<_>>(),
    )
}

/// Determines which actions are provably unnecessary, i.e. neither the maximiser nor minimiser
/// needs them to achieve their optimal value.
pub fn suboptimal_actions<M: ReadStateSpace<Ix = DefaultIx>>(
    model: &M,
    p_min: &To1<StateIdx, f64>,
    p_max: &To1<StateIdx, f64>,
    scheduler: Option<&PartialScheduler>,
    tolerance: f64,
) -> To1<ChoiceIdx, bool> {
    let mut suboptimal = To1::with_entries(vec![false; model.choices().len()]);
    for state in model.states() {
        let choices = model.choices_of_state(state);
        let lower = |choice| expected_value(model, choice, p_min);
        let upper = |choice| expected_value(model, choice, p_max);
        let Some(best_for_maximiser) = choices
            .into_iter()
            .max_by(|&a, &b| lower(a).total_cmp(&lower(b)))
        else {
            continue;
        };
        let best_for_minimiser = (choices.into_iter())
            .min_by(|&a, &b| upper(a).total_cmp(&upper(b)))
            .unwrap();
        let guaranteed_maximum = lower(best_for_maximiser);
        let guaranteed_minimum = upper(best_for_minimiser);
        let scheduled = scheduler.filter(|scheduler| scheduler.is_defined(state));
        for choice in choices {
            suboptimal[choice] = choice != best_for_maximiser
                && choice != best_for_minimiser
                && upper(choice) <= guaranteed_maximum + tolerance
                && lower(choice) >= guaranteed_minimum - tolerance
                && scheduled.is_none_or(|scheduler| scheduler.probability(choice) == 0.0);
        }
    }
    suboptimal
}

/// The expected value of taking the given choice
fn expected_value<M: ReadStateSpace<Ix = DefaultIx>>(
    model: &M,
    choice: ChoiceIdx,
    values: &To1<StateIdx, f64>,
) -> f64 {
    (model.branches_of_choice(choice).into_iter())
        .map(|branch| model.branch_probability(branch) * values[model.branch_destination(branch)])
        .sum()
}

/// The states reachable from `initial` without using choices from `excluded` or any choices from
/// states in `absorbing`
pub fn reachable<M: ReadStateSpace<Ix = DefaultIx>>(
    model: &M,
    initial: StateIdx,
    excluded: &To1<ChoiceIdx, bool>,
    absorbing: &To1<StateIdx, bool>,
) -> To1<StateIdx, bool> {
    let mut reached = To1::with_entries(vec![false; model.states().len()]);
    reached[initial] = true;
    let mut open = vec![initial];
    while let Some(state) = open.pop() {
        if absorbing[state] {
            continue;
        }
        let choices = model.choices_of_state(state).into_iter();
        for choice in choices.filter(|&choice| !excluded[choice]) {
            for branch in model.branches_of_choice(choice) {
                let successor = model.branch_destination(branch);
                if !reached[successor] {
                    reached[successor] = true;
                    open.push(successor);
                }
            }
        }
    }
    reached
}
