# Scoring: weights by hero and objective; top 3 per objective

Status: accepted; the single objective and the top 3 are superseded by ADR 0017 (build mix, top 5).

Score is the sum of `weight x value` over a build's effects, curses negative, applying the game's stacking and cap rules when readable from game data (otherwise plain sums). Weights live in a versioned data file per hero and objective, with player override. The optimiser compares all vessels the hero owns and returns the top 3 builds for each objective (damage, survivability, support). Every owned relic is a candidate for any hero.
