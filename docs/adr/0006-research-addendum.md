# Addendum to ADR 0006: web evidence for the in-game tests T1-T10

Access date for every URL: 2026-12-04. Every page below was opened by the author of this addendum; quotes are copied from the fetched page. Methods: `reader` = HTML reader; `Redlib` = Reddit pages fetched through the safereddit.com Redlib mirror (the Reddit API, `.json` and `old.reddit.com` all return 403; the mirror returns the full thread); `gviz csv` = Google Sheets `.../gviz/tq?tqx=out:csv&sheet=<tab>` or `.../export?format=csv&gid=<gid>`; `curl` of eldenring.wiki.gg is blocked (Cloudflare), the wiki.gg page was read through the reader only.

This addendum does not use the ADR or the earlier scout draft as evidence. Claims of the draft that could not be reproduced are listed in "Draft audit" and dropped.

## Sources used

| Short name | What it is | URL |
| --- | --- | --- |
| wiki.gg Relics | Eldenpedia editors' relic page (roll rules, left-most rule) | https://eldenring.wiki.gg/wiki/Nightreign:Relics |
| wiki.gg Effects | Eldenpedia relic-effect table (self-declared "stub"/work in progress; has a per-effect "Stack" icon column) | https://eldenring.wiki.gg/wiki/Nightreign:Effects/Relic_Effects |
| Fextralife Relics / Effects | Fextralife wiki, offensive effects table with a "Stackable" column | https://eldenringnightreign.wiki.fextralife.com/Relics , https://eldenringnightreign.wiki.fextralife.com/Relic_Effects , https://eldenringnightreign.wiki.fextralife.com/Increased_Maximum_Hp |
| Sheet S (Slay et al.) | The "holy spreadsheet" (credits Slay, Unlined-Betters, Emerald Wolf, Penumbra); column "Stackable with self?"; tabs: base effects (gid 754182815), deep effects incl. curses (gid 470274380) | https://docs.google.com/spreadsheets/d/1meXOw4jR1hh7YXVMeijWwSDIXnCw6Tk4hTZPq2qvyK4/ (gviz csv; credit line in tab gid 1078794188: "Sheet created by Slay with the assistance of Unlined-Betters, Emerald Wolf, and Penumbra") |
| Sheet C (Cookie Lips) | Independent sheet by YouTuber COOKIE LIPS ("Creator: COOKIE LIPS"); column "Stackable?"; tabs "Relic Effects", "Cheat Sheet" | https://docs.google.com/spreadsheets/d/1F-iT2oUXU4H4lLcqhhfNnXc_WsSA6xNUnRSYEXq_WGY/ (gviz csv, sheet names `Relic Effects`, `Cheat Sheet`; the draft wrongly attributed this id to Slay) |
| relics.pro | Community compendium; per-effect "Stack" value (Yes / No / Self Other / Self First / Self Custom / TBD); its effect ids (e.g. 7090000, 7000090, 6850700) are in the same numbering as the repo's `AttachEffectParam` ids | https://relics.pro/compendium/ (reader, 799 effect rows parsed) |
| Nexus mod | "Relic Effect Statistics" mod by Egglyberts, data from Sheet S, Smithbox exports by Cellko | https://www.nexusmods.com/eldenringnightreign/mods/425 |
| Evil-Nightreign | Open-source optimiser with in-game measurements (author zestones) | https://github.com/zestones/Evil-Nightreign/blob/main/docs/optimizer-math.md |
| Reddit threads | Tester statements (Redlib) | listed per test |

Legend for relics.pro: its own tooltip text was not retrievable. A Reddit user explains it (https://www.reddit.com/r/Nightreign/comments/1p1uhqs/i_cant_wrap_my_head_around_which_relics_stack, SpoilerAlertHeDied, 2025-11-20): "It will say "Yes" for stacking when it is an unconditional stacking. It will say "self" in red and "other" in green when it means it stacks with only other tiers of buffs." The Nexus mod page gives the same three-way split: "Any effects colored green will freely stack. Any effects colored orange only stack with the same effect of different tiers. Non-colored effects do not stack." So three behaviours exist, not two:

| Behaviour | Sheet S/C | relics.pro | Optimiser equivalent |
| --- | --- | --- | --- |
| A. adds, also with an identical copy | YES | Yes | add per copy |
| B. identical copy adds nothing, other tiers (other effect ids) add | NO + note, e.g. "+0 stacks with +1" | Self Other | once per effect id |
| C. nothing adds (exclusive group, or only first counts) | NO | No / Self First | once per group / left-most |

## Test results

Statuses: ANSWERED = an editor-maintained wiki page or datamine/community sheet states it explicitly AND a second independent source or a named tester's measured numbers agree. PARTIAL = a source states it but the second leg is missing or sources disagree. UNANSWERED = no usable source. Independence is judged by author and method; Sheet S, Sheet C, relics.pro and Fextralife are separate compilations, but their testing is not documented, so they are never counted as measurements.

### T1 Pure modifiers (class iii): same effect id on two relics

Question: do two relics carrying the exact same attack-up / flat-stat / damage-negation effect add?

- Attack-up (Physical/Magic/Fire/Lightning/Holy Attack Up, Improved Guard Counters, Initial Standard Attack, spell schools, weapon-type attack): YES, adds.
  - Sheet S base tab: `Offensive | Physical Attack Up +0/1/2 | Increases physical damage by 1.04x/1.05x/1.06x | Yes`; `Magic/Fire/Lightning/Holy Attack Up +0/1/2 ... | Yes`; `Improved Guard Counters | ... | Yes`; deep tab `Physical Attack Up +3/4 | ... | Yes`.
  - Sheet C: `Physical Attack Up | Physical damage +3% | YES` (+1, +2 also YES), `Improved Guard Counters | YES`.
  - relics.pro: `Physical Attack Up +4 (6001401) ... Yes`.
  - Fextralife Relic_Effects, Stackable column: Physical Attack Up family "Yes", Fire/Holy/Lightning/Magic families "Yes".
  - Reddit u/Davidelol, 2025-10-12 (https://www.reddit.com/r/Nightreign/comments/1o4zak4/physicalelement_attack_up_01234_do_stack_even_on/, Redlib): "All these types of effects to stack even on the same +, stop spreading misinformation. The only type of "attack up" that don's stack at the same +, are "increased attack power against poisoned/frostbitten enemies"."
  - Measured number: u/JDF8, 2025-12-22 (https://www.reddit.com/r/Nightreign/comments/1psu7ku/do_two_physical_attack_up_relics_stack, Redlib): "I have Phys +4/+4/+3 on my wylder, which is 1.38x physical damage". With the sheet values (+4 = 1.12x, +3 = 1.105x) the product 1.12 x 1.12 x 1.105 = 1.386 matches 1.38; the sum 1 + 0.12 + 0.12 + 0.105 = 1.345 does not. Two identical +4 copies therefore both count, and they multiply.
  - Measured in-game by the Evil-Nightreign author (Wylder, level 1, backstab on the same soldier, baseline crit 241; `Improved Critical Hits` base tier, x1.18 per copy): "one copy of the sigma=1 level (x1.18) | 282 | x1.170" and "two copies of the sigma=1 level | 335 | x1.188 vs the single copy". 335 / 241 = 1.39 = 1.18 squared.
- Flat stat bonuses (Vigor/Mind/Endurance/Strength/Dexterity/Intelligence/Faith/Arcane/Poise +N): YES, adds.
  - Sheet S: `Stat | Vigor +1/2/3 | Self-explanatory | Yes | +20 / +40 / +60 Max HP`; Sheet C: `Vigor +1 ... YES`; relics.pro `Vigor +1 (7000000) ... Yes`; wiki.gg Effects: the `Vigor +1` row carries the green "Stack" icon (the icon image name in the page is `ER_Custom_UI_Asset_Green_Checkmark.png`; legend text: "If an effect can be stacked with itself across separate Relics.").
  - Reddit u/Carmine_Laguzi0, 2025-06-25 (https://www.reddit.com/r/Nightreign/comments/1lkd4v9/which_relic_effects_stack_and_which_do_not): "The stat bonuses definitely stack (str+, dex+ etc.)" (own testing, no numbers).
- Damage negation (Magic/Fire/Lightning/Holy/Physical Negation Up, Improved Damage Negation at Low HP): YES, adds (multiplicatively).
  - Sheet S: `Magic/Fire/Lightning/Holy Damage Negation Up | ... 10% | Yes`; `Improved Damage Negation at Low HP | ... 16% when HP is below 40% | Yes`; Sheet C: all YES; relics.pro `Improved Damage Negation at Low HP (7012300) ... Yes`.
  - Reddit u/AkintundeX, 2025-09-09 (https://www.reddit.com/r/Nightreign/comments/1nc26fp/relic_improve_damage_negation_at_low_hp_do_they): "They stack multiplicatively." and u/NihiRagnarK: "Yea it stacks. Someone online beats ED Gladius solo using Raider with this low health build by standing there without touching the controller at all". No measured numbers.

Status: ANSWERED for attack-up and flat stats; ANSWERED (compilations only, no measured numbers) for damage negation.

Side finding (outside T1): stacking is multiplicative for attack and negation, not additive (Evil-Nightreign numbers above; JDF8's 1.38x; u/Chroff on the Night-Invader thread: "they stack by multyplying 1.07 for each so the increase 1.070, 1.145, 1.225, 1.310", https://www.reddit.com/r/Nightreign/comments/1mf24qy/stacking_night_invader_and_evergaol_effects_worth). The optimiser's weighted sum ranks builds almost identically but its absolute scores are not game numbers.

### T2 Triggered / conditional effects (class v)

Question: which triggered effects stack with a copy of themselves?

Finding: there is no usable generic rule. The community compilations give an effect-by-effect flag, and both outcomes occur among triggered effects:

- Does not add (behaviour B/C):
  - `Taking attacks improves attack power`: Sheet S `No`, Sheet C `NO`, relics.pro (id 10001) `No`, Fextralife Relic_Effects (Stackable column) "No"; Fextralife deep rows: "After taking damage, damage +15% for 10 seconds. This buff can be refreshed if you take damage again. Does not stack."
  - `Defeating enemies fills more of the Art gauge` (id 7090000): Sheet S `No`, Sheet C `NO`, relics.pro `Self Other`, Fextralife `No`. Measured: u/jusafuto, 2025-07-17 (https://www.reddit.com/r/Nightreign/comments/1l2oov1/do_relic_effects_stack/, Redlib): "I did just test "Defeating Enemies fills more of the Art Gauge" and contrary to what this says, it does ***not*** stack."
  - Guardian art healing: u/Nerrozi, 2025-06-03 (https://www.reddit.com/r/Nightreign/comments/1l2mcbd/do_art_relics_effects_stack): "i did testing and it doesn't stack, i recorded two instances in the training area 1 with 1 relic 1 with both and matched up the timelines and position of both health bars." (Class vi, see T7.)
  - Weapon-type conditionals, `Improved Attack Power with 3+ <type> Equipped`, `Max HP/FP Up with 3+ ...`: Sheet S `No`, Sheet C `NO`, Fextralife `No` (attack ones). Reddit u/Historical_Rock_9973, 2026-03-29 (https://www.reddit.com/r/Nightreign/comments/1s6tgrn/does_max_fp_3_stacks): "It doesnt. goes up to 180 only" (own test of two Max-FP-with-3+-catalysts relics).
  - HP/FP restoration on weapon-type attacks, `HP Restoration upon Thrusting Counterattack`, `Partial HP Restoration upon Post-Damage Attacks`, `HP Recovery From Successful Guarding`, `Critical Hits Earn Runes`, grease, Night-Invader/Evergaol, poison/rot/frost attack-up: all `No` in Sheet S and Sheet C.
- Adds (behaviour A):
  - `FP Restoration upon Successive Attacks`: Sheet S `Yes`, Sheet C `YES`, relics.pro (id 10000) `Yes`. Reddit u/Fat_Beezy, 2025-06-03 (https://www.reddit.com/r/Nightreign/comments/1l0ist4/fp_restoration_successive_attacks): "I had two "FP on successive attacks" on a Barrage bow, and it was basically infinite mana with how fast you attack and regain FP." (qualitative).
  - `Improved Damage Negation at Low HP` (T1), `Improved Critical Hits` base tier, `Improved Initial Standard Attack`, `Improved Roar & Breath`, stance-breaking: `Yes`.

Status: PARTIAL. The per-effect flags are consistent across three compilations for the examples above and two measured "does not stack" cases (jusafuto, Nerrozi) exist, but there is no measured number for any "adds" triggered effect except the Critical-Hits pair, and no rule predicts the flag. The three ids named in the ADR (7032200, 7036000, 7090000) were only checkable by name; relics.pro lists the first two under its own ids (10001, 10000).

### T3 Left-most rule and the red mark (exclusive groups)

Question: with two relics that clash on starting-armament affinity or skill, which applies, and is it marked?

- wiki.gg Relics: "If a Nightfarer is equipping Relics with clashing abilities (e.g. two different Relics that modify the starting armament's weapon skill or affinity), the ability from the left-most Relic will override all others, and the clashing abilities highlighted with a red exclamation mark on the corner of their icon."
- Fextralife Relics: "If two abilities are compatible individually but clash with each other, such as two abilities both trying to grant different elemental infusions to a starter weapon, the game flags this with a red exclamation mark icon, and in that case, the left-most relic takes priority and overrides the others."
- Reddit PSA thread (https://www.reddit.com/r/Nightreign/comments/1lf376b/psawhy_sealed_urns_exist, Redlib, OP u/Unlucky-Gold7921, 2025-06-19): "If you have Relic Effects in conflict, the left one has priority."
- Sheets: all 7 imbues and all 20 skill-change effects are `No` (Sheet C; Sheet S: `Start of game | Starting Weapon deals [element] Damage ... | No | ... Does not stack with "Stating armament inflicts "x" status"`).

Status: ANSWERED for "left-most wins, clash gets a red mark" (two wikis + a tester post; no measured numbers). UNANSWERED: whether "left-most" runs across normal and deep slots, and whether the position is vessel slot order. Optimiser consequence in "Proposed changes".

### T4 Single-member exclusive groups (class iv): flat +100 max HP etc.

Question: do two relics with `Increased Maximum HP` (+100 HP) both apply?

- wiki.gg Effects: row `Increased Maximum HP` (`+100 max HP (equivalent to 5 Vigor)`, unique to Night/Dark Night of the Fathom) shows the red "Stack" icon (image `ER_UI_Asset_Red_Cross.png`); the same table shows the green icon for `Vigor +1`, which fits the sheets. (The icon colour is read from the image file name, the picture itself was not viewed.)
- Fextralife (Increased_Maximum_Hp): "Relic Effect: +100 HP, equivalent to 5 Vigor. Does not stack with copies of itself."
- Sheet S: `Increased maximum HP/FP/Stamina ... | No | +100 Max HP / 25 Max FP / 10 Max Stamina. Exclusive to (Dark) Night of the Fathom, Wise, Champion respectively`; Sheet C: `Increased Maximum HP/FP/Stamina | NO`; relics.pro (7000090/7000190/7000290) `Self Other`.
- Reddit u/Lunesy, 2025-09-20 (https://www.reddit.com/r/Nightreign/comments/1nm7r1r/does_dark_night_of_the_fathom_stacks_with, Redlib): "(Dark) Night of the Fathom's max HP is +100HP, and doesn't stack. The Deep Relic effect is +10% max HP, and does stack". The deep +10% effect is a different effect: Sheet S deep tab `Increased Maximum HP | Increases maximum HP by 1.1x | Yes`; wiki.gg Effects deep row `+10% max HP` shows a green stack icon.
- The stonesword-key effect: only Sheet S (`Stonesword in possession at start of expedition | No`). Not confirmed by a second source.

Status: ANSWERED for +100 HP / +25 FP / +10 stamina (count once; the deep +10% / +15% / +12% variants add). PARTIAL for the stonesword key. No measured numbers exist for either, only compilations plus one tester statement.

### T5 `isStrongestEffect` / lowest + top tier of one effect

Question: does a "strongest tier only" mechanism exist (a +4 hiding a +0 of the same effect)?

No source describes such a mechanism. Every source says tiers of one effect coexist:

- wiki.gg Relics: "If a Relic effect is marked as "cannot stack" but has +1/+2 variations or the like, it cannot stack with duplicates of the exact same strength, but can with its variants. (e.g. a +1 version will not stack with another +1, but will take effect along its +2 version.)" (This sentence is on wiki.gg, not on Fextralife as the draft claimed.)
- Measured, Evil-Nightreign: relic carrying both levels of `improvedCriticalHits`: "350 | x1.452 ~ 1.18 . 1.23 | levels coexist" (baseline crit 241). A second copy of the +1 level: "350 | unchanged | sigma=0: one instance".
- Reddit u/Schiffers, 2025-09-14 (https://www.reddit.com/r/Nightreign/comments/1nggzrr/do_the_1_versions_of_deep_relics_stack_with_the): "equipping +1 and +2 yields to 1.6875" (= 1.25 x 1.35, multiplicative). u/Drabdaze same thread: "Defeating enemies for Ultimate +0 stacks with +1." and u/semeai: "tested it in game, the new ones don't stack with the old ones but the new ones stack with themselves." (Partial HP Restoration, see contradictions.)
- Sheet C: `Improved Critical Hits +1 | NO | Stacks with "Improved Critical Hits" but not with +1 since its unique.`; `Stamina Recovery upon Landing Attacks +1 | NO | It stacks with "Stamina Recovery upon Landing Attacks" but not another +1 since its unique.` Sheet S: `Improved Critical Hits +0/1 ... +0 stack with +1 and +0 can stack with another +0 but +1 can not stack with itself`.

Status: ANSWERED: no "strongest only" rule; `isStrongestEffect` carries no stacking information. The group-401000 check (two different effects of one compatibility group) is covered by T10.

### T6 Tiers: two different tiers / two equal tiers (class i vs ii)

Question: do different tiers add, and do equal tiers add or count once?

Answer: depends on the effect (behaviour A or B), which resolves the contradiction in the draft.

- Behaviour A, same tier adds, other tiers add: Physical/Magic/Fire/Lightning/Holy Attack Up (+0 to +4), Improved Guard Counters, Initial Standard Attack, Improved (spell school/Sorceries/Incantations), all damage negations, status resistances, stats, Cooldown Reduction, Ultimate Art Gauge +N. Sources: Davidelol (quoted in T1); u/JDF8 2025-11-20 (https://www.reddit.com/r/Nightreign/comments/1p1uhqs/i_cant_wrap_my_head_around_which_relics_stack): "Magic/phys/affinity attack and negation stack with the same + number, as do improved incants and sorceries. You can test in sparring grounds"; u/Drabdaze (https://www.reddit.com/r/Nightreign/comments/1nggzrr/do_the_1_versions_of_deep_relics_stack_with_the): "Physical +4 (or any other element Relic) stacks with identical copies."; Sheet S deep tab: `Improved Physical Damage Negation +1/2 ... | Yes`.
- Behaviour B, same tier counts once, other tiers add: Attack power up when facing poison/rot/frostbite-afflicted enemy (+0/+1/+2), grease (+0/+1/+2), Sleep/Madness in vicinity, Art-gauge effects (+0/+1), HP Restoration upon Thrusting Counterattack, Improved Critical Hits +1 (unique), Stamina Recovery +1. Sources: Sheet S deep tab, e.g. `Attack power up when facing poison/scarlet rot/frostbite-afflicted enemy +1/2 | ... | No | Different levels stack (ex. +1 stacks with +2)`, `Sleep/Madness in Vicinity Improves Attack Power +0/+1 | ... | No | +0 stacks with +1`; relics.pro `Self Other` for ids 7260000/6260000/6260001, 6030900/6030901, 6090000, 6160000; Reddit u/SpoilerAlertHeDied (p1uhqs): "Attack up facing poison enemy only stacks with the +0, +1, +2 (+1 and +1 don't stack), but physical attack up +2 stacks with physical attack up +2."; u/OwlBot3000, 2026-01-30 (https://www.reddit.com/r/Nightreign/comments/1qqsnfu/do_relic_effects_stack_in_deep_of_night): "Poisoned/Frostbite +0/+1/+2 don't stack with duplicates of the same numeric value."
- Custom: Partial HP Restoration upon Post-Damage Attacks: Sheet S deep tab `+1 stacks with +2, but neither stack with +0`; relics.pro `Self Custom`; testers semeai/EffectiveGear/Drabdaze (nggzrr). Treated as ANSWERED (three sources agree) but it is neither A nor B.
- Dormant Power Helps Discover <weapon>: relics.pro `Self First` ("Only the first of these effects is active."), Sheet S deep tab: "Priority is given to first one in order."

Status: ANSWERED. Measured numbers exist only for Improved Critical Hits (Evil-Nightreign) and one Partial-HP multiplier claim; the rest is compilations plus testers.

### T7 Character-exclusive effects (class vi)

Question: do two relics with the same hero-exclusive effect add on that hero?

- Measured with numbers: u/Berstich, 2025-06-01 (https://www.reddit.com/r/Nightreign/comments/1l0x485/what_stacks_and_what_do_somethings_do): "tested this one, NO, having 2 equpied does not raise the character skill damage. With basic dagger (and +2 dex), none equipped damage 99, 1 equipped damage 105, 2 equipped damage 105." (Duchess Improved Character Skill Attack Power.)
- Sheet S: all `Character` rows `No` (e.g. `[Duchess] Improved Character Skill Attack Power | ... | No`); Sheet C: all 30 `Character` rows `NO`; relics.pro: `[Scholar]`, `[Undertaker]`, `[Raider]` rows `No`.
- Reddit u/[deleted] 2025-06-03 (https://www.reddit.com/r/Nightreign/comments/1l2oov1/do_relic_effects_stack/): "So far from my personal testing, character specific ones do not stack. The normal ones stack though."
- wiki.gg roll rule 3 ("A Relic cannot contain more than one ability from the Character-exclusive category.") is about rolling, not equipping; the draft wrongly cited it as stacking evidence.

Status: ANSWERED (count once per effect id). A conflicting statement exists, see contradictions (Duchess).

### T8 Counters (class vii): Evergaol prisoner / Night Invader / Sorcerer's Rise / great-enemy

Question: do two relics with the same per-event counter effect add?

- Sheet S: `Attack power permanently increased for each evergaol prisoner defeated | Increases damage by 1.05x per Evergaol boss | No`; `Attack power up after defeating a Night Invader | ... 1.07x per invader | No`; `Max FP increased for each Sorcerer's Rise unlocked | ... | No`; deep tab `Max HP increased for each great enemy defeated at a Great Church ... | No` (also Fort, Ruin, Great Encampment).
- Sheet C: Evergaol, Night Invader, Sorcerer's Rise: `NO`. Fextralife Relic_Effects lists Night Invader `No`; its Evergaol deep rows are "TBA".
- Measured: u/TheKazarka (the original poster who claimed stacking), 2025-06-16 (https://www.reddit.com/r/Nightreign/comments/1lcz5ic/the_evergaol_prisoner_bonus_build_is_busted, Redlib): "UPD. THE BONUS DOES NOT STACK." after first reporting "My normally 240 Hammer became 310 in 3 evergaols". u/Upbeat-Reaction3081 in the same thread: "No, the evergoal relic effect doesn't stack. You gain 5% per jail done. Having 2 of them doesn't make you gain 10%, it's still 5%." u/jstucky95 (https://www.reddit.com/r/Nightreign/comments/1l0x485/what_stacks_and_what_do_somethings_do, 2025-06-08): "Worth mentioning that "Attack power permanently increased for each evergaol prisoner defeated" also does not stack." The draft's "77 -> 81 damage" numbers are not on that page.
- Night Invader: u/MasterNoodlePoodle, 2025-08-01 (https://www.reddit.com/r/Nightreign/comments/1mf24qy/stacking_night_invader_and_evergaol_effects_worth): "Night invader buff isnt stackable though unfortunately". u/Drabdaze in the same thread: "Yes, Invader Relic works just like the Gaol one." (consistent).
- Note: the counter itself accumulates per event (one relic gives +5% per prisoner, 7 prisoners = ~1.05^7); only a second relic adds nothing.

Status: ANSWERED. The measured evidence is the OP's retraction (no numbers stated for the retest) plus compilations; no measured numbers beyond that.

### T9 Curses (class viii)

Question: do two relics with the same curse double the penalty?

- Sheet S deep tab, Category `Curse`, every row `Stackable with self? = Yes`, e.g. `Reduced Flask HP Restoration | Reduces HP gained from flasks by 0.85x | Yes`, `Continuous HP Loss | Decreases HP by 2/s | Yes`, `Near Death Reduces Max HP | ... | Yes`, `Taking Damage Causes [Status] Buildup | ... | Yes`.
- relics.pro: ids 6830000-6851700 (`Reduced Strength and Intelligence`, `Reduced Rune Acquisition`, `Reduced Damage Negation After Evading`, `Lower Attack When Below Max HP`, `Near Death Reduces Max HP`, ...) all `Yes`.
- Nexus mod page (Egglyberts): "Deep Relic curses will always stack, and so the stat text has no special color."
- Reddit: no thread was found in which a named tester measured two identical curses. The mod text and relics.pro derive from the same community data as Sheet S, so they are not independent confirmation.

Status: PARTIAL. All sources say they stack; no measurement found.

### T10 Compatibility-group pairs: red mark / suppression

Question: for two effects that share a compatibility id but are not in one exclusivity group (e.g. two attack-ups), is there any red mark or suppression when equipped?

- The red mark is documented only for the clash class (wiki.gg Relics and Fextralife quote in T3: "two abilities both trying to grant different elemental infusions", "modify the starting armament's weapon skill or affinity").
- u/Upbeat-Reaction3081 (lcz5ic): "stuff which doesn't work is greyed out and has some icon signifying it. it doesn't for many passive effects for whatever reason and only appears for stuff like starting armament status or element, starting AoW and certain starting items related effects."
- u/Historical_Rock_9973 (s6tgrn): two non-stacking Max-FP-with-3+ relics: "It doesnt. goes up to 180 only but i dont see the red mark (the one that shows up on the relics page)".
- Attack-up effects of one family stack in full (T1, T6), so there is no suppression for them.
- Compatibility ids never appear in any web source; the sheets and wikis describe only roll-time categories ("There can never be more than one effect from each stacking-category on the same relic at a time", wiki.gg Effects). That matches the ADR rule that `compatibilityId` is a roll constraint, not an equip rule, but this is a consistency statement, not proof.

Status: ANSWERED for: no red mark and no suppression outside starting-armament affinity/skill clashes; the non-stacking passives silently count once. The claim about the `compatibilityId` value itself cannot be settled from the web.

## Summary table

| Test | Status | One-line answer | Sources |
| --- | --- | --- | --- |
| T1 | ANSWERED (attack-up, flat stat); ANSWERED without numbers (negation) | Identical effect ids add, multiplicatively (1.12 x 1.12 x 1.105 = 1.386 vs measured 1.38; two Critical-Hit copies 1.188 each vs one) | Reddit o4zak4, psu7ku, nc26fp, lkd4v9; Sheet S/C; relics.pro; Evil-Nightreign |
| T2 | PARTIAL | No generic rule; flag per effect: most triggered effects count once, but FP-on-successive, damage negation at low HP, crit-hit boost add | Sheet S/C; relics.pro; Fextralife; Reddit l2oov1, l0ist4, l2mcbd, s6tgrn |
| T3 | ANSWERED (clash class); slot-order scope UNANSWERED | Left-most relic wins and the clash gets a red mark; normal-vs-deep order unknown | wiki.gg Relics; Fextralife Relics; Reddit lf376b |
| T4 | ANSWERED (+100 HP/+25 FP/+10 stamina); PARTIAL (stonesword key) | Count once; the deep +10% HP variant is a different effect and adds | wiki.gg Effects; Fextralife Increased_Maximum_Hp; Sheet S/C; relics.pro; Reddit nm7r1r |
| T5 | ANSWERED | No "strongest only" rule; tiers of one effect coexist (Critical Hits +0 and +1 multiply to x1.452) | wiki.gg Relics; Evil-Nightreign; Reddit nggzrr |
| T6 | ANSWERED | Effect-dependent: A adds at same tier; B counts once per tier but other tiers add; two custom cases | Sheets; relics.pro; Reddit p1uhqs, psu7ku, qqsnfu, nggzrr |
| T7 | ANSWERED | Character effects count once per effect id (Duchess: 99 / 105 / 105) | Reddit l0x485; Sheet S/C; relics.pro |
| T8 | ANSWERED | Counters count once (second Evergaol relic adds nothing) | Reddit lcz5ic, l0x485, mf24qy; Sheet S/C |
| T9 | PARTIAL | Curses said to stack in full; no measurement found | Sheet S; relics.pro; Nexus mod 425 |
| T10 | ANSWERED | Red mark only for starting-armament affinity/skill clashes; same-group attack-ups just stack | wiki.gg Relics; Reddit lcz5ic, s6tgrn |

## Contradictions between sources

1. Same-tier stacking of attack-up effects (the contradiction inside the draft). Not a real conflict: it is two different families. u/Davidelol's own post excludes poison/frostbite ("The only type of "attack up" that don's stack at the same +, are "increased attack power against poisoned/frostbitten enemies"."). Physical/element attack-up: same tier adds. Facing poison/rot/frostbite, grease, art-gauge +N: same tier counts once, other tiers add.
2. Continuous HP Recovery: Sheet C `NO` versus Sheet S `Yes (Exclusive to Blessed Iron Coin and Dark Night of the Fathom)` and relics.pro (ids 7001100, 350200, 8540000) `Yes`. Madness Continually Recovers FP: Sheet C `NO`, relics.pro (7xxxxxx) `Yes`, Sheet S `No`. Continuous FP Recovery: Sheet S `Yes`, relics.pro (7006500) `No`. Unresolved.
3. Duchess Improved Character Skill Attack Power: u/Berstich (99 / 105 / 105) and u/DevinnTheDude ("I tested with 2 of Duchess' "Improved Character Skill damage " relics on the target dummy. No damage increase on Restage when equipping 2.", https://www.reddit.com/r/Nightreign/comments/1l2mcbd/do_art_relics_effects_stack) say no; u/Izzy-Mercury, 2025-08-24 (same thread): "I just tested it on the target dummy, Duchess skill improvements do in fact stack." Two tests with numbers or a recording versus one bare claim; sheets and relics.pro side with "no stack".
4. Partial HP Restoration +0 versus +1/+2: Sheet S "+1 stacks with +2, but neither stack with +0" and testers semeai/EffectiveGear/Drabdaze agree; u/Schiffers (same thread, nggzrr) says "+1 & 2 stacks together, but neither truely "stack" with +0" (same), but also "They essentially all stack with each other" for the family generally; the thread contains both "+0 stacks" and "+0 does not" statements for other effects, and Drabdaze: "Defeating enemies for Ultimate +0 stacks with +1."
5. Night Invader relic: u/MasterNoodlePoodle "isnt stackable" versus u/Chroff (31% from 1.07 per invader) and u/Lars5621 ("A massive 28% buff if you kill 2 packs"): the latter count kills of one relic's counter, not two relics. Not a conflict about relic copies.
6. Stack-flag disagreements between Sheet C and relics.pro/Sheet S were machine-compared for effects that exist in both with 7xxxxxx ids: only the three rows in item 2 differ.
7. Fextralife lists Evergaol/Night-Invader deep rows as `TBA` while Sheet S and Sheet C list them as `No`; Fextralife's Stackable column also lists the whole Physical/Fire/Holy/Lightning/Magic Attack Up families as one `Yes` row, so it cannot show the within-family tier behaviour.

## Rule to proposed optimiser change (ANSWERED tests only)

`core/src/optimise.rs` today: same `exclusivityId` counts once; single-hero or `permanentSpEffectId` effects count once per effect id; everything else adds.

| Rule from evidence | Test | Proposed change |
| --- | --- | --- |
| Attack-up, flat stat, negation, guard counter, spell school and similar effects add per copy (and multiply) | T1, T6 | Keep "adds up" for these. Score product of multipliers instead of a sum if scores should match in-game numbers (separate change). |
| +100 max HP/+25 FP/+10 stamina count once; deep +10%/+15%/+12% variants are separate effects | T4 | Already covered if those four effect ids share exclusivity groups per ADR; keep. |
| Behaviour-B families (poison/rot/frostbite attack-up, grease, sleep/madness-in-vicinity, art-gauge +N, thrusting counterattack, Improved Critical Hits +1, Stamina Recovery +1) count once per effect id, other tiers add | T6 | Add a per-effect stack mode `AddPerCopy | OncePerId | OnceGroup` read from a table keyed by effect id (source: relics.pro `Stack` column, ids are the same as `AttachEffectParam`; cross-check with Sheet S). `OncePerId` applies to `Self Other`/`No`-with-tiers effects, replacing the data predicate of ADR rule 2 for them. |
| Triggered/conditional effects are flagged per effect, not by a data rule | T2 (partial) | Do not change until T2 is settled for the heavy hitters, but note the table above already lists the known `No` rows. |
| Character-exclusive effects count once per effect id | T7 | No change (rule 2 already). |
| Counters count once per effect id | T8 | No change (rule 2 already). |
| No "strongest only" mechanism; tiers coexist | T5 | No change (matches ADR rule 5); keep `isStrongestEffect` unused. |
| Left-most relic wins for starting-armament affinity/skill clashes | T3 | The optimiser may choose slot order, so keeping the best-scoring effect is achievable if the best relic can be placed left of its rivals within colour constraints. If placement is forced by colour slots, apply left-most; this needs the order question below answered for deep slots. |
| Red mark appears only for starting-armament clashes; same-group attack-ups stack | T10 | No change; `compatibilityId` stays unused. |
| Partial HP Restoration: +1 and +2 add, +0 does not add with them | T6 | Add a custom group `partialHpRestoration`: counts the best of {+0} versus {+1 and +2 together}. |

## Remaining questions for the maintainer, ranked by effect on optimiser scores

1. T2 triggered effects (PARTIAL). Largest effect: the optimiser adds every non-exclusive effect, and the compilations flag a large share of conditional effects (3+ weapon-type attack, HP/FP restoration per weapon type, grease, Night Invader, poison/frost attack-up, art-gauge effects) as non-stacking, so builds that repeat them are overscored. The per-effect flags exist but are unmeasured for most rows. Minimal procedure: pick the effects the optimiser repeats most in its top builds (likely 3+ weapon attack, HP/FP-on-hit, art-gauge-on-kill, taking-attacks); on the training dummy record the stats-screen value or one fixed hit with one relic, then with two identical relics, same loadout; "unchanged" means count once. The ids to test first: 7032200, 7036000, 7090000 (as in the ADR) plus the weapon-type 3+ family.
2. Per-effect conflicts (T2 sub-question). Continuous HP Recovery (sources split: Sheet C `NO` versus Sheet S and relics.pro `Yes`), Continuous FP Recovery and Madness Continually Recovers FP. Procedure: equip one, then two copies, and read HP regeneration per second on a hit-free dummy for 20 s (2 HP/s expected for one).
3. T9 curses. If curses did not stack, the optimiser would double-count penalties (survivability) on deep builds. Procedure: Deep-of-Night loadout with one relic carrying `Reduced Strength and Intelligence`, then two such relics; read Strength/Intelligence on the stats screen (-3 vs -6), and test `Reduced Flask HP Restoration` by flask heal amount (x0.85 vs x0.7225).
4. T3 scope (UNANSWERED part). Whether the left-most rule counts across normal and deep slots, and the order within vessel slot positions. Procedure: put two clashing imbue relics, one in a normal slot and one in a deep slot (Deep of Night), swap them, and read which affinity the starting weapon shows and which gets the red mark.
5. T4 stonesword key. Single source. Procedure: two relics with `Stonesword in possession at start of expedition`; count Stonesword Keys on expedition start.
6. Multiplicative scoring (outside T1-T10). Two Physical Attack Up +4 relics: read the weapon's attack rating on the stats screen with none, one and two; expected x1.12 and x1.2544.

## Draft audit (claims not supported, dropped)

- `https://docs.adr/0006-effect-stacking-rules.md` is not a real URL, and the repo's ADR is not evidence.
- "u/Camera_Jumpy ... look how many proc ticks": that user and quote are not in https://www.reddit.com/r/Nightreign/comments/1l2oov1/do_relic_effects_stack/ (all comments were read).
- "77 -> 81 damage" and "3 evergaol relics": not on the Evergaol thread; the thread has TheKazarka's 240 -> 310 claim, later retracted.
- "+1 will not stack with another +1" attributed to Fextralife: it is on wiki.gg Relics. "Different tiers stack, but the same tier does not" in a wiki.gg/Holy-Bible effect table: not found in the pages read.
- Switchblade Gaming: secondary, lists "Sources: Steam Community Discussion, Relics.pro Compendium (community research, Tier 4)"; not independent, not used.
- Ken's strategy guide and https://www.reddit.com/r/Nightreign/comments/1l3uvtk: not opened, claims dropped.
- Attribution of sheet id 1F-iT2oUXU4H4lLcqhhfNnXc_WsSA6xNUnRSYEXq_WGY to Slay et al.: it is COOKIE LIPS' sheet; the Slay sheet is 1meXOw4jR1hh7YXVMeijWwSDIXnCw6Tk4hTZPq2qvyK4.
