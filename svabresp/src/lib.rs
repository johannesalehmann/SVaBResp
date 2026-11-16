use crate::build::build;
use crate::coop_game_solver::build_cooperative_game;
use crate::grouping::{Grouping, GroupingScheme, StateIdx};
use crate::preprocessing::potentially_responsible_states;
use crate::responsibility::Responsibility;
use crate::scheduler::PartialScheduler;
use prism_model_builder::To1;
use prism_model_builder::probabilistic_models::traits::{
    ReadAtomicPropositionsMaybe, ReadInitialStatesMaybe,
};
use prism_model_builder::queries::ProcessedQuery;
use probabilistic_models::DefaultIx;
use probabilistic_models::base_model::{AnyBaseModel, Mdp, TransitionSystem, TurnBased};
use probabilistic_models::traits::{ReadChoiceLabelsMaybe, ReadValuationsMaybe};
use probabilistic_properties::{NonDeterminismKind, PathFormula, Query, StateFormula};
use tiny_pmc::{API, OptionalModel};

pub mod build;
pub mod coop_game;
pub mod coop_game_solver;
pub mod grouping;
pub mod preprocessing;
pub mod responsibility;
pub mod scheduler;
pub mod shapley;

pub fn compute_responsibility_from_files(
    files: &[String],
    constants: &str,
    grouping: &mut dyn GroupingScheme,
    scheduler_file: Option<&str>,
    player: Option<&str>,
) -> Responsibility {
    let mut built = build(files, constants, grouping);
    let scheduler = scheduler_file.map(|path| parse_scheduler(&mut built.model, path));
    compute_responsibility(
        built.model,
        &built.query,
        built.grouping,
        scheduler.as_ref(),
        player,
    )
}

/// `model` is only borrowed mutably to lend its choice labels to the parser; they are restored
/// before returning.
fn parse_scheduler(model: &mut OptionalModel, path: &str) -> PartialScheduler {
    let file = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("Failed to read scheduler file `{path}`: {e}"));
    let model = model
        .as_ref()
        .try_with_choice_labels()
        .expect("Schedulers can only be used for models with choice labels")
        .try_with_valuations()
        .expect("Schedulers can only be used for models with state valuations");
    probabilistic_models::for_concrete_base!(model, |m| PartialScheduler::parse(&m, file))
}

pub fn compute_responsibility(
    model: OptionalModel,
    query: &ProcessedQuery<API>,
    grouping: Grouping,
    scheduler: Option<&PartialScheduler>,
    player: Option<&str>,
) -> Responsibility {
    let model = model
        .try_with_atomic_propositions()
        .expect("Model must contain atomic propositions")
        .try_with_initial_states()
        .expect("Model must contain initial states")
        .try_convert_initial_states_to_single()
        .map_err(|(_, e)| e)
        .expect("Model must contain exactly one initial state");

    let goal = if let Query::ProbabilityValue {
        non_determinism: Some(NonDeterminismKind::Maximise),
        path: PathFormula::Eventually { condition },
    } = query
        && let StateFormula::Expression(goal) = condition.as_ref()
    {
        goal
    } else {
        panic!("Can only handle queries of form `Pmax=? [F some_expression]");
    };

    let mut controlled_states = None;
    let model = model.map_base(|base| {
        let (base, controlled) = game_to_single_player_model(base, player);
        controlled_states = controlled;
        base
    });
    if model.base_is_mdp() {
        let mdp = model.base_into_mdp().unwrap();
        let goal_states = To1::with_entries(mdp.atomic_propositions[*goal].values().as_slice());

        let mut potentially_responsible = potentially_responsible_states(&mdp.base);
        if let Some(controlled) = &controlled_states {
            for (responsible, &controlled) in potentially_responsible.iter_mut().zip(controlled) {
                *responsible &= controlled;
            }
        }
        let (restricted, link) = grouping.restrict_to_states(&potentially_responsible);
        let parallel_groups = std::thread::available_parallelism().map_or(0, |n| n.get().ilog2());
        let coop_game = build_cooperative_game(
            mdp.base,
            mdp.initial.index,
            &goal_states,
            &restricted,
            scheduler,
            parallel_groups as usize,
            1e-6,
        );

        let mut values = vec![0.0; grouping.groups.len()];
        for (index, value) in coop_game.shapley_values().into_iter().enumerate() {
            values[link.new_to_old_index(index)] = value;
        }
        Responsibility::new(grouping.groups, values)
    } else {
        panic!("Unsupported model type: {:?}", model.base.model_type())
    }
}

fn game_to_single_player_model(
    base: AnyBaseModel,
    player: Option<&str>,
) -> (AnyBaseModel, Option<To1<StateIdx, bool>>) {
    match base {
        AnyBaseModel::StochasticGame(game) => {
            let controlled = states_controlled_by(&game.players, player);
            (
                AnyBaseModel::Mdp(Mdp::with_graph(game.graph)),
                Some(controlled),
            )
        }
        AnyBaseModel::NonstochasticGame(game) => {
            let controlled = states_controlled_by(&game.players, player);
            (
                AnyBaseModel::TransitionSystem(TransitionSystem::with_graph(game.graph)),
                Some(controlled),
            )
        }
        other => {
            if player.is_some() {
                panic!("Players are not supported for non-game models");
            }
            (other, None)
        }
    }
}

fn states_controlled_by(
    owners: &TurnBased<DefaultIx>,
    player: Option<&str>,
) -> To1<StateIdx, bool> {
    let player =
        player.expect("Game models can only be handled when a player is explicitly specified");
    let player = owners
        .players
        .index_by_name(player)
        .unwrap_or_else(|| panic!("The game has no player `{player}`"));
    owners.state_to_owner.map(|&owner| owner == player)
}
