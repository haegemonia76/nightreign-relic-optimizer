//! Numeric magnitudes of relic effects, from `SpEffectParam` (ADR 0003).
//!
//! An `AttachEffectParam` row (a relic effect) names up to three passive
//! `SpEffectParam` rows; those carry what the effect really does (`physicsAttackRate
//! = 1.06`, `addLifeForceStatus = 3`, `magicConsumptionRate = 0.85`, ...). This
//! module decodes the rows and turns them into one number per effect.
//!
//! The field layout of `SpEffectParam` follows the Smithbox Nightreign paramdef
//! (GPL-3.0, <https://github.com/vawser/Smithbox/tree/main/src/Smithbox.Data/Assets/PARAM/NR/Defs/SpEffectParam.xml>);
//! offsets are computed from the field list like the other params in
//! [`regulation`](super::regulation). Two deviations from the XML, checked
//! against the real param (row size 1024): `endPadding[8]` (removed in param
//! version 10200000) is absent, and so are the last four fields (`*_old`).
//!
//! # Magnitude
//!
//! For one effect, [`EffectValues::magnitude`] is the largest *strength* over
//! the recognised fields of its passive SpEffects (plus the SpEffects they
//! trigger, up to three hops through `cycleOccurrenceSpEffectId`,
//! `atkOccurrenceSpEffectId`, ...). The strength of a field is its distance from
//! the neutral value:
//!
//! * rate fields (neutral `1.0`, e.g. attack rate, damage cut rate, max HP rate,
//!   consumption rate, cooldown reduction): `|v - 1| * 100`, i.e. percentage
//!   points, the unit the game shows (`1.12` -> `12`, `0.85` -> `15`);
//! * additive fields (neutral `0`, e.g. stat deltas, resistance points, flat HP,
//!   target priority): `|v|`.
//!
//! Distance from neutral is orientation-free, so a "lower is stronger" effect
//! (`isLowerValueStronger`: cooldown/FP-cost reductions, target priority) needs
//! no inversion: `0.8` is stronger than `0.9` because it is further from `1.0`,
//! and the game's negative displayed values (`-20`) are taken as `20`. When an
//! effect has no recognised SpEffect field, the game's own
//! `displayedModifierValue` is used as `|v|` unless `ignoreDisplayedModifierValue`
//! is set (`displayPercentageSymbol` only changes how the game prints it; the
//! number is the same). Without either, there is no magnitude.
//!
//! The raw magnitude mixes units across different kinds of effect (percent vs
//! points), so it is only ever compared inside a *series*.
//!
//! # Series and value
//!
//! A series is a set of effects that differ only by tier: same `compatibilityId`,
//! same `isLowerValueStronger`, same passive SpEffect shape (every field other
//! than the magnitudes, cosmetics and trigger ids equal, and the same set of
//! non-neutral magnitude fields). [`EffectValues::value`] is the magnitude
//! divided by the smallest magnitude of its series: **relative strength within
//! the same effect series**, `1.0` for the base tier, e.g. `1.0`, `1.25`, `1.5`
//! for attack rates of 4 %, 5 % and 6 %. Effects alone in their series, and
//! effects without a magnitude, are `1.0`.
//!
//! ## Composition with the weights
//!
//! Weights are per category (one weight for every physical attack up tier) and
//! `WeightProfile`'s `[scale]` table already multiplies a category weight by a
//! tier factor. Score is `weight x [scale] x value`, so feeding these values
//! *and* a `[scale]` that encodes the same tier ratio counts the tier twice.
//! Use one of the two: with [`EffectValues`] in play, `[scale]` entries that
//! only restate a series' tier ratio should be dropped (the value already
//! carries it, from the game's real numbers). The weight then expresses the
//! importance of the base tier of the series, nothing else.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::regulation::{Kind::*, Layout, Regulation, RegulationError, Slot, f, opt, param_rows};

/// `SpEffectParam` layout (Smithbox NR paramdef, see the module docs).
pub(crate) const SP_EFFECT: Layout = Layout {
    fields: &[
        f("iconId", S32),
        f("conditionHp", F32),
        f("effectEndurance", F32),
        f("motionInterval", F32),
        f("maxHpRate", F32),
        f("maxMpRate", F32),
        f("maxStaminaRate", F32),
        f("slashDamageCutRate", F32),
        f("blowDamageCutRate", F32),
        f("thrustDamageCutRate", F32),
        f("neutralDamageCutRate", F32),
        f("magicDamageCutRate", F32),
        f("fireDamageCutRate", F32),
        f("thunderDamageCutRate", F32),
        f("physicsAttackRate", F32),
        f("magicAttackRate", F32),
        f("fireAttackRate", F32),
        f("thunderAttackRate", F32),
        f("physicsAttackPowerRate", F32),
        f("magicAttackPowerRate", F32),
        f("fireAttackPowerRate", F32),
        f("thunderAttackPowerRate", F32),
        f("physicsAttackPower", S32),
        f("magicAttackPower", S32),
        f("fireAttackPower", S32),
        f("thunderAttackPower", S32),
        f("physicsDiffenceRate", F32),
        f("magicDiffenceRate", F32),
        f("fireDiffenceRate", F32),
        f("thunderDiffenceRate", F32),
        f("subSaBonusRate_WeakA", F32),
        f("subSaBonusRate_WeakB", F32),
        f("subSaBonusRate_WeakC", F32),
        f("subSaBonusRate_WeakD", F32),
        f("subSaBonusRate_WeakE", F32),
        f("subSaBonusRate_WeakF", F32),
        f("poisonInflictRate", F32),
        f("lookAtTargetPosOffset", F32),
        f("behaviorId", S32),
        f("changeHpRate", F32),
        f("changeHpPoint", S32),
        f("changeMpRate", F32),
        f("changeMpPoint", S32),
        f("mpRecoverChangeSpeed", S32),
        f("changeStaminaRate", F32),
        f("changeStaminaPoint", S32),
        f("staminaRecoverChangeSpeed", S32),
        f("magicEffectTimeChange", F32),
        f("diseaseInflictRate", F32),
        f("frostInflictRate", F32),
        f("staminaAttackRate", F32),
        f("poizonAttackPower", S32),
        f("diseaseAttackPower", S32),
        f("bloodAttackPower", S32),
        f("curseAttackPower", S32),
        f("fallDamageRate", F32),
        f("soulRate", F32),
        f("sleepInflictRate", F32),
        f("madnessInflictRate", F32),
        f("soul", S32),
        f("animIdOffset", S32),
        f("haveSoulRate", F32),
        f("targetPriority", F32),
        f("sightSearchEnemyRate", F32),
        f("hearingSearchEnemyRate", F32),
        f("applyIdOnKillSp", S32),
        f("registPoizonChangeRate", F32),
        f("registDiseaseChangeRate", F32),
        f("registBloodChangeRate", F32),
        f("registCurseChangeRate", F32),
        f("secondaryIconId", S32),
        f("lifeReductionRate", F32),
        f("hpRecoverRate", F32),
        f("replaceSpEffectId", S32),
        f("cycleOccurrenceSpEffectId", S32),
        f("atkOccurrenceSpEffectId", S32),
        f("guardDefFlickPowerRate", F32),
        f("guardStaminaCutRate", F32),
        f("rayCastPassedTime", S16),
        f("magicSubCategoryChange1", U8),
        f("magicSubCategoryChange2", U8),
        f("bowDistRate", S16),
        f("spCategory", S16),
        f("categoryPriority", U8),
        f("saveCategory", S8),
        f("changeMagicSlot", U8),
        f("changeMiracleSlot", U8),
        f("heroPointDamage", S8),
        f("defFlickPower", U8),
        f("flickDamageCutRate", U8),
        f("bloodDamageRate", U8),
        f("dmgLv_None", S8),
        f("dmgLv_S", S8),
        f("dmgLv_M", S8),
        f("dmgLv_L", S8),
        f("dmgLv_BlowM", S8),
        f("dmgLv_Push", S8),
        f("dmgLv_Strike", S8),
        f("dmgLv_BlowS", S8),
        f("dmgLv_Min", S8),
        f("dmgLv_Uppercut", S8),
        f("dmgLv_BlowLL", S8),
        f("dmgLv_Breath", S8),
        f("atkAttribute", U8),
        f("spAttribute", U8),
        f("stateInfo", U16),
        f("wepParamChange", U8),
        f("moveType", U8),
        f("lifeReductionType", U16),
        f("throwCondition", U8),
        f("addBehaviorJudgeId_condition", S8),
        f("freezeDamageRate", U8),
        f("effectTargetSelf", Bits(1)),
        f("effectTargetFriend", Bits(1)),
        f("effectTargetEnemy", Bits(1)),
        f("effectTargetPlayer", Bits(1)),
        f("effectTargetAI", Bits(1)),
        f("effectTargetLive", Bits(1)),
        f("effectTargetGhost", Bits(1)),
        f("disableSleep", Bits(1)),
        f("disableMadness", Bits(1)),
        f("effectTargetAttacker", Bits(1)),
        f("dispIconNonactive", Bits(1)),
        f("regainGaugeDamage", Bits(1)),
        f("bAdjustMagicAblity", Bits(1)),
        f("bAdjustFaithAblity", Bits(1)),
        f("bGameClearBonus", Bits(1)),
        f("magParamChange", Bits(1)),
        f("miracleParamChange", Bits(1)),
        f("clearSoul", Bits(1)),
        f("requestSOS", Bits(1)),
        f("requestBlackSOS", Bits(1)),
        f("requestForceJoinBlackSOS", Bits(1)),
        f("requestKickSession", Bits(1)),
        f("requestLeaveSession", Bits(1)),
        f("requestNpcInveda", Bits(1)),
        f("noDead", Bits(1)),
        f("bCurrHPIndependeMaxHP", Bits(1)),
        f("corrosionIgnore", Bits(1)),
        f("sightSearchCutIgnore", Bits(1)),
        f("hearingSearchCutIgnore", Bits(1)),
        f("antiMagicIgnore", Bits(1)),
        f("fakeTargetIgnore", Bits(1)),
        f("fakeTargetIgnoreUndead", Bits(1)),
        f("fakeTargetIgnoreAnimal", Bits(1)),
        f("grabityIgnore", Bits(1)),
        f("disablePoison", Bits(1)),
        f("disableDisease", Bits(1)),
        f("disableBlood", Bits(1)),
        f("disableCurse", Bits(1)),
        f("enableCharm", Bits(1)),
        f("enableLifeTime", Bits(1)),
        f("bAdjustStrengthAblity", Bits(1)),
        f("bAdjustAgilityAblity", Bits(1)),
        f("eraseOnBonfireRecover", Bits(1)),
        f("throwAttackParamChange", Bits(1)),
        f("requestLeaveColiseumSession", Bits(1)),
        f("isExtendSpEffectLife", Bits(1)),
        f("hasTarget", Bits(1)),
        f("replanningOnFire", Bits(1)),
        f("vowType0", Bits(1)),
        f("vowType1", Bits(1)),
        f("vowType2", Bits(1)),
        f("vowType3", Bits(1)),
        f("vowType4", Bits(1)),
        f("vowType5", Bits(1)),
        f("vowType6", Bits(1)),
        f("vowType7", Bits(1)),
        f("vowType8", Bits(1)),
        f("vowType9", Bits(1)),
        f("vowType10", Bits(1)),
        f("vowType11", Bits(1)),
        f("vowType12", Bits(1)),
        f("vowType13", Bits(1)),
        f("vowType14", Bits(1)),
        f("vowType15", Bits(1)),
        f("repAtkDmgLv", S8),
        f("sightSearchRate", F32),
        f("effectTargetOpposeTarget", Bits(1)),
        f("effectTargetFriendlyTarget", Bits(1)),
        f("effectTargetSelfTarget", Bits(1)),
        f("effectTargetPcHorse", Bits(1)),
        f("effectTargetPcDeceased", Bits(1)),
        f("isContractSpEffectLife", Bits(1)),
        f("isWaitModeDelete", Bits(1)),
        f("isIgnoreNoDamage", Bits(1)),
        f("changeTeamType", S8),
        f("dmypolyId", S16),
        f("vfxId", S32),
        f("accumuOverFireId", S32),
        f("accumuOverVal", S32),
        f("accumuUnderFireId", S32),
        f("accumuUnderVal", S32),
        f("accumuVal", S32),
        f("eye_angX", U8),
        f("eye_angY", U8),
        f("addDeceasedLv", S16),
        f("vfxId1", S32),
        f("vfxId2", S32),
        f("vfxId3", S32),
        f("vfxId4", S32),
        f("vfxId5", S32),
        f("vfxId6", S32),
        f("vfxId7", S32),
        f("freezeAttackPower", S32),
        f("AppearAiSoundId", S32),
        f("addFootEffectSfxId", S16),
        f("dexterityCancelSystemOnlyAddDexterity", S8),
        f("teamOffenseEffectivity", S8),
        f("toughnessDamageCutRate", F32),
        f("weakDmgRateA", F32),
        f("weakDmgRateB", F32),
        f("weakDmgRateC", F32),
        f("weakDmgRateD", F32),
        f("weakDmgRateE", F32),
        f("weakDmgRateF", F32),
        f("darkDamageCutRate", F32),
        f("darkDiffenceRate", F32),
        f("quaternaryIconId", S32),
        f("darkAttackRate", F32),
        f("darkAttackPowerRate", F32),
        f("darkAttackPower", S32),
        f("bloodInflictRate", F32),
        f("curseInflictRate", F32),
        f("conditionHpRate", F32),
        f("consumeStaminaRate", F32),
        f("itemDropRate", F32),
        f("changePoisonResistPoint", S32),
        f("changeDiseaseResistPoint", S32),
        f("changeBloodResistPoint", S32),
        f("changeCurseResistPoint", S32),
        f("changeFreezeResistPoint", S32),
        f("slashAttackRate", F32),
        f("blowAttackRate", F32),
        f("thrustAttackRate", F32),
        f("neutralAttackRate", F32),
        f("slashAttackPowerRate", F32),
        f("blowAttackPowerRate", F32),
        f("thrustAttackPowerRate", F32),
        f("neutralAttackPowerRate", F32),
        f("slashAttackPower", S32),
        f("blowAttackPower", S32),
        f("thrustAttackPower", S32),
        f("neutralAttackPower", S32),
        f("subSa", S16),
        f("subSaBonusMax", S16),
        f("subSaBonusRate_Magic", F32),
        f("subSaBonusRate_Fire", F32),
        f("subSaBonusRate_Lightning", F32),
        f("subSaBonusRate_Holy", F32),
        f("tertiaryIconId", S32),
        f("madnessDamageRate", U8),
        f("isUseStatusAilmentAtkPowerCorrect", Bits(1)),
        f("isUseAtkParamAtkPowerCorrect", Bits(1)),
        f("dontDeleteOnDead", Bits(1)),
        f("disableFreeze", Bits(1)),
        f("isDisableNetSync", Bits(1)),
        f("shamanParamChange", Bits(1)),
        f("isStopSearchedNotify", Bits(1)),
        f("isCheckAboveShadowTest", Bits(1)),
        f("addBehaviorJudgeId_add", U16),
        f("saReceiveDamageRate", F32),
        f("changeGuardAngle", S16),
        f("wepTypeTrigger", S16),
        f("wepTypeTriggerCount", S8),
        f("startingItemAmount", S8),
        f("enemyStateInfoTrigger", S16),
        f("startGoodsId", S32),
        f("heroStatusId", S32),
        f("startSwordArtsId", S32),
        f("defEnemyDmgCorrectRate_Physics", F32),
        f("defEnemyDmgCorrectRate_Magic", F32),
        f("defEnemyDmgCorrectRate_Fire", F32),
        f("defEnemyDmgCorrectRate_Thunder", F32),
        f("defEnemyDmgCorrectRate_Dark", F32),
        f("defObjDmgCorrectRate", F32),
        f("subSaBonusRate_Poison", F32),
        f("subSaBonusRate_ScarletRot", F32),
        f("subSaBonusRate_Bleed", F32),
        f("subSaBonusRate_Blight", F32),
        f("subSaBonusRate_Frostbite", F32),
        f("subSaBonusRate_Sleep", F32),
        f("subSaBonusRate_Madness", F32),
        f("spEffectTextId_2", S32),
        f("spEffectTextId_3", S32),
        f("spEffectTextId_4", S32),
        f("registFreezeChangeRate", F32),
        f("invocationConditionsStateChange1", U16),
        f("invocationConditionsStateChange2", U16),
        f("invocationConditionsStateChange3", U16),
        f("hearingAiSoundLevel", S16),
        f("chrProxyHeightRate", F32),
        f("addAwarePointCorrectValue_forMe", F32),
        f("addAwarePointCorrectValue_forTarget", F32),
        f("sightSearchEnemyAdd", F32),
        f("sightSearchAdd", F32),
        f("hearingSearchAdd", F32),
        f("hearingSearchRate", F32),
        f("hearingSearchEnemyAdd", F32),
        f("value_Magnification", F32),
        f("artsConsumptionRate", F32),
        f("magicConsumptionRate", F32),
        f("shamanConsumptionRate", F32),
        f("miracleConsumptionRate", F32),
        f("changeHpEstusFlaskRate", S32),
        f("changeHpEstusFlaskPoint", S32),
        f("changeMpEstusFlaskRate", S32),
        f("changeMpEstusFlaskPoint", S32),
        f("changeHpEstusFlaskCorrectRate", F32),
        f("changeMpEstusFlaskCorrectRate", F32),
        f("applyIdOnGetSoul", S32),
        f("extendLifeRate", F32),
        f("contractLifeRate", F32),
        f("defObjectAttackPowerRate", F32),
        f("effectEndDeleteDecalGroupId", S16),
        f("addLifeForceStatus", S8),
        f("addWillpowerStatus", S8),
        f("addEndureStatus", S8),
        f("addVitalityStatus", S8),
        f("addStrengthStatus", S8),
        f("addDexterityStatus", S8),
        f("addMagicStatus", S8),
        f("addFaithStatus", S8),
        f("addLuckStatus", S8),
        f("deleteCriteriaDamage", U8),
        f("magicSubCategoryChange3", U8),
        f("spAttributeVariationValue", U8),
        f("atkFlickPower", U8),
        f("wetConditionDepth", U8),
        f("changeSaRecoveryVelocity", F32),
        f("regainRate", F32),
        f("saAttackPowerRate", F32),
        f("sleepAttackPower", S32),
        f("madnessAttackPower", S32),
        f("registSleepChangeRate", F32),
        f("registMadnessChangeRate", F32),
        f("changeSleepResistPoint", S32),
        f("changeMadnessResistPoint", S32),
        f("sleepDamageRate", U8),
        f("applyPartsGroup", U8),
        f("clearTarget", Bits(1)),
        f("fakeTargetIgnoreAjin", Bits(1)),
        f("fakeTargetIgnoreMirageArts", Bits(1)),
        f("requestForceJoinBlackSOS_B", Bits(1)),
        f("isDestinedDeathHpMult", Bits(1)),
        f("isHpBurnEffect", Bits(1)),
        f("unknown_0x352_6", Bits(1)),
        f("isPeriodicEffect", Bits(1)),
        f("isStartingWeaponLevelEffect", Bits(1)),
        f("isOnlyOutsideSafeZone", Bits(1)),
        f("eraseOnNearDeath", Bits(1)),
        f("displayIconForPermamentEffect", Bits(1)),
        f("unknown_239e", Bits(1)),
        f("stopAccumuAutoGain", Bits(1)),
        f("requireBuffableWeapon", Bits(1)),
        f("isIgnoreSpecialNoDamage", Bits(1)),
        f("changeSuperArmorPoint", F32),
        f("changeSaPoint", F32),
        f("hugeEnemyPickupHeightOverwrite", F32),
        f("poisonDefDamageRate", F32),
        f("diseaseDefDamageRate", F32),
        f("bloodDefDamageRate", F32),
        f("curseDefDamageRate", F32),
        f("freezeDefDamageRate", F32),
        f("sleepDefDamageRate", F32),
        f("madnessDefDamageRate", F32),
        f("overwrite_maxBackhomeDist", U16),
        f("overwrite_backhomeDist", U16),
        f("overwrite_backhomeBattleDist", U16),
        f("overwrite_BackHome_LookTargetDist", U16),
        f("goodsConsumptionRate", F32),
        f("guardStaminaMult", F32),
        f("ultimateArtGaugeRate", F32),
        f("characterSkillCooldownReduction", F32),
        f("ultimateArtGauge", F32),
        f("ultimateArtGaugeRecovery", U16),
        f("arrowBehaviorOffset", U8),
        f("playerHandValue", U8),
        f("spEffectTextId_1", S32),
        f("currentHealthAttackRate", F32),
        f("triggerOnWepType", U8),
        f("triggerAttachedWeapon", U8),
        f("additionalCharacterSkillUse", U8),
        f("triggerEffectOnKnockback_unk", S8),
        f("weakPointValue", U16),
        f("runeDiscountValue", U8),
        f("modifyPlayerLevel", S8),
        f("ultimateArtDuration", F32),
        f("restageAttackRate", F32),
        f("categoryPriorityGroup", S32),
        f("revenantFamily_spEffectId_1", S32),
        f("revenantFamily_spEffectId_2", S32),
        f("revenantFamily_spEffectId_3", S32),
        f("triggerDamageType", U8),
        f("unknown_241b_1", Bits(1)),
        f("isSubSaUseMultiplayCorrect", Bits(1)),
        f("dedupeAccumuTrigger", Bits(2)),
        f("syncTotalHp", Bits(1)),
        f("unknown_241b_6", Bits(1)),
        f("dispDartDebuffStacks", Bits(1)),
        f("unknown_241b_8", Bits(1)),
        f("randomChanceValue", U8),
        f("unknown_241d", S8),
        opt("unk_00", S32),
        opt("necromancyActivationSpEffectId", S32),
        opt("ultimateArtGaugeChargeRate", F32),
        opt("conditionStamina", F32),
        opt("conditionStaminaMin", F32),
        opt("poisonDamageRate", U8),
        opt("diseaseDamageRate", U8),
        opt("unk_05", S16),
        opt("rainDamageCorrection", F32),
        opt("weaponTypeDiscovery", S32),
        opt("heroStatusModifier", S32),
        opt("analyzeAcquire_effectId", S32),
        opt("analyzeSelfLevel1_effectId", S32),
        opt("analyzeSelfLevel2_effectId", S32),
        opt("analyzeSelfLevel3_effectId", S32),
        opt("startMagicId", S32),
    ],
};

/// Neutral value of a magnitude field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Neutral {
    /// Multiplier: no effect at `1.0`; strength is `|v - 1|` in percent.
    One,
    /// Additive: no effect at `0`; strength is `|v|`.
    Zero,
}

/// Fields that carry the magnitude of an effect.
const MAGNITUDE_FIELDS: &[(&str, Neutral)] = &[
    ("maxHpRate", Neutral::One),
    ("maxMpRate", Neutral::One),
    ("maxStaminaRate", Neutral::One),
    ("slashDamageCutRate", Neutral::One),
    ("blowDamageCutRate", Neutral::One),
    ("thrustDamageCutRate", Neutral::One),
    ("neutralDamageCutRate", Neutral::One),
    ("magicDamageCutRate", Neutral::One),
    ("fireDamageCutRate", Neutral::One),
    ("thunderDamageCutRate", Neutral::One),
    ("darkDamageCutRate", Neutral::One),
    ("toughnessDamageCutRate", Neutral::One),
    ("physicsAttackRate", Neutral::One),
    ("magicAttackRate", Neutral::One),
    ("fireAttackRate", Neutral::One),
    ("thunderAttackRate", Neutral::One),
    ("darkAttackRate", Neutral::One),
    ("slashAttackRate", Neutral::One),
    ("blowAttackRate", Neutral::One),
    ("thrustAttackRate", Neutral::One),
    ("neutralAttackRate", Neutral::One),
    ("physicsAttackPowerRate", Neutral::One),
    ("magicAttackPowerRate", Neutral::One),
    ("fireAttackPowerRate", Neutral::One),
    ("thunderAttackPowerRate", Neutral::One),
    ("darkAttackPowerRate", Neutral::One),
    ("slashAttackPowerRate", Neutral::One),
    ("blowAttackPowerRate", Neutral::One),
    ("thrustAttackPowerRate", Neutral::One),
    ("neutralAttackPowerRate", Neutral::One),
    ("saAttackPowerRate", Neutral::One),
    ("physicsDiffenceRate", Neutral::One),
    ("magicDiffenceRate", Neutral::One),
    ("fireDiffenceRate", Neutral::One),
    ("thunderDiffenceRate", Neutral::One),
    ("darkDiffenceRate", Neutral::One),
    ("soulRate", Neutral::One),
    ("hpRecoverRate", Neutral::One),
    ("extendLifeRate", Neutral::One),
    ("ultimateArtGaugeRate", Neutral::One),
    ("ultimateArtGaugeChargeRate", Neutral::One),
    ("characterSkillCooldownReduction", Neutral::One),
    ("consumeStaminaRate", Neutral::One),
    ("artsConsumptionRate", Neutral::One),
    ("magicConsumptionRate", Neutral::One),
    ("shamanConsumptionRate", Neutral::One),
    ("miracleConsumptionRate", Neutral::One),
    ("goodsConsumptionRate", Neutral::One),
    ("changeHpEstusFlaskCorrectRate", Neutral::One),
    ("changeMpEstusFlaskCorrectRate", Neutral::One),
    ("addLifeForceStatus", Neutral::Zero),
    ("addWillpowerStatus", Neutral::Zero),
    ("addEndureStatus", Neutral::Zero),
    ("addVitalityStatus", Neutral::Zero),
    ("addStrengthStatus", Neutral::Zero),
    ("addDexterityStatus", Neutral::Zero),
    ("addMagicStatus", Neutral::Zero),
    ("addFaithStatus", Neutral::Zero),
    ("addLuckStatus", Neutral::Zero),
    ("changePoisonResistPoint", Neutral::Zero),
    ("changeDiseaseResistPoint", Neutral::Zero),
    ("changeBloodResistPoint", Neutral::Zero),
    ("changeCurseResistPoint", Neutral::Zero),
    ("changeFreezeResistPoint", Neutral::Zero),
    ("changeSleepResistPoint", Neutral::Zero),
    ("changeMadnessResistPoint", Neutral::Zero),
    ("changeHpPoint", Neutral::Zero),
    ("changeMpPoint", Neutral::Zero),
    ("changeStaminaPoint", Neutral::Zero),
    ("changeHpRate", Neutral::Zero),
    ("changeMpRate", Neutral::Zero),
    ("changeStaminaRate", Neutral::Zero),
    ("physicsAttackPower", Neutral::Zero),
    ("magicAttackPower", Neutral::Zero),
    ("fireAttackPower", Neutral::Zero),
    ("thunderAttackPower", Neutral::Zero),
    ("darkAttackPower", Neutral::Zero),
    ("staminaRecoverChangeSpeed", Neutral::Zero),
    ("mpRecoverChangeSpeed", Neutral::Zero),
    ("itemDropRate", Neutral::Zero),
    ("runeDiscountValue", Neutral::Zero),
    ("targetPriority", Neutral::Zero),
    ("weakPointValue", Neutral::Zero),
    ("additionalCharacterSkillUse", Neutral::Zero),
    ("changeSaPoint", Neutral::Zero),
    ("changeSuperArmorPoint", Neutral::Zero),
    ("ultimateArtGauge", Neutral::Zero),
    ("ultimateArtGaugeRecovery", Neutral::Zero),
    ("changeHpEstusFlaskPoint", Neutral::Zero),
    ("changeMpEstusFlaskPoint", Neutral::Zero),
];

/// Fields naming another SpEffect that this one triggers.
const REF_FIELDS: &[&str] = &[
    "cycleOccurrenceSpEffectId",
    "atkOccurrenceSpEffectId",
    "replaceSpEffectId",
    "applyIdOnKillSp",
    "applyIdOnGetSoul",
    "accumuOverFireId",
    "accumuUnderFireId",
    "necromancyActivationSpEffectId",
    "revenantFamily_spEffectId_1",
    "revenantFamily_spEffectId_2",
    "revenantFamily_spEffectId_3",
];

/// Fields that never distinguish one series from another (icons, effects,
/// texts).
const COSMETIC_FIELDS: &[&str] = &[
    "iconId",
    "secondaryIconId",
    "tertiaryIconId",
    "quaternaryIconId",
    "vfxId",
    "vfxId1",
    "vfxId2",
    "vfxId3",
    "vfxId4",
    "vfxId5",
    "vfxId6",
    "vfxId7",
    "spEffectTextId_1",
    "spEffectTextId_2",
    "spEffectTextId_3",
    "spEffectTextId_4",
    "AppearAiSoundId",
    "dmypolyId",
    "addFootEffectSfxId",
    "effectEndDeleteDecalGroupId",
];

/// How the decoder treats one field of the layout.
#[derive(Clone, Copy)]
enum Role {
    Magnitude(Neutral),
    Reference,
    Cosmetic,
    /// Everything else: part of the row's shape.
    Shape,
}

/// A recognised magnitude field with a non-neutral value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Modifier {
    /// Paramdef field name.
    pub field: &'static str,
    /// Raw value of the field (as float; additive integer fields are exact).
    pub value: f32,
}

impl Modifier {
    /// Whether the field is a rate (neutral `1.0`) rather than an additive one.
    pub fn is_rate(&self) -> bool {
        MAGNITUDE_FIELDS
            .iter()
            .any(|(n, k)| *n == self.field && *k == Neutral::One)
    }

    /// Strength of the field: percentage points for rates, points otherwise.
    pub fn strength(&self) -> f64 {
        let neutral = MAGNITUDE_FIELDS
            .iter()
            .find(|(n, _)| *n == self.field)
            .map(|(_, k)| *k);
        match neutral {
            Some(Neutral::One) => (f64::from(self.value) - 1.0).abs() * 100.0,
            _ => f64::from(self.value).abs(),
        }
    }
}

/// A rate field (neutral `1.0`) of an effect and its per-copy factor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rate {
    /// Paramdef field name, e.g. `physicsAttackRate`: the family copies of
    /// different effects multiply in.
    pub field: &'static str,
    /// Raw value of the field, e.g. `1.06` for +6 % attack, `0.9` for 10 %
    /// less damage taken. Never `1.0`.
    pub factor: f64,
}

/// The decoded part of a `SpEffectParam` row that matters for scoring.
#[derive(Clone, Debug, PartialEq)]
pub struct SpEffectParam {
    /// Row ID.
    pub id: i32,
    /// Recognised magnitude fields that differ from their neutral value.
    pub modifiers: Vec<Modifier>,
    /// SpEffect IDs this row triggers (non-zero, positive).
    pub triggers: Vec<i32>,
    /// Hash of everything that is not a magnitude, cosmetic or trigger field,
    /// plus which magnitude fields are active: equal for tiers of one series.
    pub shape: u64,
}

/// A field of [`SP_EFFECT`] resolved once per decode.
struct Resolved {
    name: &'static str,
    slot: Slot,
    role: Role,
    float: bool,
}

fn resolve() -> Vec<Resolved> {
    let mut out = Vec::new();
    SP_EFFECT.walk(
        |name, slot, _| {
            let field = SP_EFFECT
                .fields
                .iter()
                .find(|fl| fl.name == name)
                .expect("walked field exists");
            let role = if let Some((_, n)) = MAGNITUDE_FIELDS.iter().find(|(m, _)| *m == name) {
                Role::Magnitude(*n)
            } else if REF_FIELDS.contains(&name) {
                Role::Reference
            } else if COSMETIC_FIELDS.contains(&name) {
                Role::Cosmetic
            } else {
                Role::Shape
            };
            out.push(Resolved {
                name: field.name,
                slot,
                role,
                float: matches!(field.kind, F32),
            });
        },
        false,
    );
    out
}

fn fnv(hash: &mut u64, v: u64) {
    for b in v.to_le_bytes() {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

/// Decodes every row of the `SpEffectParam` PARAM file.
pub(crate) fn decode_sp_effects(
    data: &[u8],
) -> Result<BTreeMap<i32, SpEffectParam>, RegulationError> {
    let fields = resolve();
    let rows = param_rows("SpEffectParam", data, &SP_EFFECT)?;
    let mut out = BTreeMap::new();
    for (id, row) in rows {
        out.insert(id, decode_row(id, row, &fields));
    }
    Ok(out)
}

fn decode_row(id: i32, row: &[u8], fields: &[Resolved]) -> SpEffectParam {
    let mut modifiers = Vec::new();
    let mut triggers = Vec::new();
    let mut shape = 0xcbf2_9ce4_8422_2325u64;
    for (index, fl) in fields.iter().enumerate() {
        let raw = fl.slot.read(row);
        match fl.role {
            Role::Magnitude(neutral) => {
                let value = if fl.float {
                    fl.slot.read_f32(row)
                } else {
                    raw as f32
                };
                let neutral = match neutral {
                    Neutral::One => 1.0,
                    Neutral::Zero => 0.0,
                };
                if value.is_finite() && (value - neutral).abs() > 1e-6 {
                    modifiers.push(Modifier {
                        field: fl.name,
                        value,
                    });
                    fnv(&mut shape, index as u64);
                }
            }
            Role::Reference => {
                if raw > 0 {
                    triggers.push(raw);
                }
            }
            Role::Cosmetic => {}
            Role::Shape => {
                if raw != 0 {
                    fnv(&mut shape, index as u64);
                    fnv(&mut shape, u64::from(raw as u32));
                }
            }
        }
    }
    SpEffectParam {
        id,
        modifiers,
        triggers,
        shape,
    }
}

// ---------------------------------------------------------------------------
// Effect values
// ---------------------------------------------------------------------------

/// How many SpEffect hops are followed from a passive SpEffect.
const MAX_TRIGGER_DEPTH: usize = 3;

/// Where an effect's magnitude came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    /// Recognised `SpEffectParam` fields.
    SpEffect,
    /// `AttachEffectParam.displayedModifierValue`.
    Displayed,
}

#[derive(Clone, Debug)]
struct Entry {
    magnitude: f64,
    source: Source,
    /// Fields behind the magnitude (empty for [`Source::Displayed`]).
    modifiers: Vec<Modifier>,
    series: u64,
}

/// Numeric strength of every relic effect, derived from `SpEffectParam`.
///
/// See the [module documentation](self) for the definitions of magnitude, series
/// and value and for how the value composes with the weight profile's `[scale]`.
#[derive(Clone, Debug, Default)]
pub struct EffectValues {
    entries: HashMap<u32, Entry>,
    /// Series key -> (smallest magnitude, member count).
    series: HashMap<u64, (f64, usize)>,
    /// Passive SpEffect IDs per effect, for [`describe`](Self::describe).
    passives: HashMap<u32, [i32; 3]>,
}

impl EffectValues {
    /// Derives magnitudes and series values for every effect of `regulation`.
    pub fn build(regulation: &Regulation) -> Self {
        let mut out = EffectValues::default();
        for effect in regulation.effects() {
            let Ok(id) = u32::try_from(effect.id) else {
                continue;
            };
            out.passives.insert(id, effect.passive_sp_effect_ids);
            let mut modifiers = Vec::new();
            let mut seen = HashSet::new();
            let mut shape = 0xcbf2_9ce4_8422_2325u64;
            fnv(&mut shape, effect.compatibility_id as u32 as u64);
            fnv(&mut shape, u64::from(effect.is_lower_value_stronger));
            for sp in effect.passive_sp_effect_ids {
                fnv(&mut shape, 0xffff);
                if sp > 0 {
                    collect(regulation, sp, 0, &mut seen, &mut modifiers, &mut shape);
                }
            }
            let derived = modifiers.iter().map(Modifier::strength).fold(0.0, f64::max);
            let entry = if derived > 0.0 {
                Entry {
                    magnitude: derived,
                    source: Source::SpEffect,
                    modifiers,
                    series: shape,
                }
            } else {
                let ignored = regulation
                    .effect_display(effect.id)
                    .is_some_and(|d| d.ignore_displayed_modifier_value);
                let shown = f64::from(effect.displayed_modifier_value).abs();
                if ignored || shown == 0.0 {
                    continue;
                }
                let mut series = 0x84222325cbf29ce4u64;
                fnv(&mut series, effect.attach_text_id as u32 as u64);
                fnv(&mut series, effect.compatibility_id as u32 as u64);
                fnv(&mut series, u64::from(effect.is_lower_value_stronger));
                Entry {
                    magnitude: shown,
                    source: Source::Displayed,
                    modifiers: Vec::new(),
                    series,
                }
            };
            let slot = out.series.entry(entry.series).or_insert((f64::INFINITY, 0));
            slot.0 = slot.0.min(entry.magnitude);
            slot.1 += 1;
            out.entries.insert(id, entry);
        }
        out
    }

    /// Raw magnitude of an effect (see the module docs for the unit), `None`
    /// when no magnitude can be derived. Only comparable inside one series.
    pub fn magnitude(&self, effect_id: u32) -> Option<f64> {
        self.entries.get(&effect_id).map(|e| e.magnitude)
    }

    /// Relative strength within the effect's series: `1.0` for the base tier and
    /// `magnitude / base magnitude` for stronger tiers; `1.0` when there is no
    /// magnitude. Always finite and `>= 1.0`; larger means stronger, also for
    /// `isLowerValueStronger` effects.
    pub fn value(&self, effect_id: u32) -> f64 {
        let Some(entry) = self.entries.get(&effect_id) else {
            return 1.0;
        };
        match self.series.get(&entry.series) {
            Some((base, _)) if *base > 0.0 => entry.magnitude / base,
            _ => 1.0,
        }
    }

    /// The strongest rate field behind the effect's magnitude and its raw
    /// factor, `None` when the effect has no SpEffect rate field (additive
    /// fields, displayed values). Ties keep the first field in row order.
    pub fn rate(&self, effect_id: u32) -> Option<Rate> {
        let entry = self.entries.get(&effect_id)?;
        if entry.source != Source::SpEffect {
            return None;
        }
        let mut best: Option<(f64, &Modifier)> = None;
        for m in entry.modifiers.iter().filter(|m| m.is_rate()) {
            let strength = m.strength();
            if best.is_none_or(|(b, _)| strength > b) {
                best = Some((strength, m));
            }
        }
        best.map(|(_, m)| Rate {
            field: m.field,
            factor: f64::from(m.value),
        })
    }

    /// [`rate`](Self::rate) as a closure, the shape `Optimiser::with_rates`
    /// takes.
    pub fn rate_fn(&self) -> impl Fn(u32) -> Option<Rate> + '_ {
        move |effect_id| self.rate(effect_id)
    }

    /// [`value`](Self::value) as a closure, the shape `Optimiser::with_values`
    /// takes.
    pub fn as_fn(&self) -> impl Fn(u32) -> f64 + '_ {
        move |effect_id| self.value(effect_id)
    }

    /// One-line debug summary of how the value of an effect was derived: field
    /// names and numbers only.
    pub fn describe(&self, effect_id: u32) -> String {
        let Some(entry) = self.entries.get(&effect_id) else {
            return match self.passives.get(&effect_id) {
                Some(p) => format!("effect {effect_id}: no magnitude (passive {p:?}) -> 1"),
                None => format!("effect {effect_id}: not in regulation -> 1"),
            };
        };
        let (base, members) = self.series.get(&entry.series).copied().unwrap_or((0.0, 0));
        let from = match entry.source {
            Source::SpEffect => entry
                .modifiers
                .iter()
                .map(|m| format!("{}={}", m.field, m.value))
                .collect::<Vec<_>>()
                .join(" "),
            Source::Displayed => "displayedModifierValue".to_owned(),
        };
        format!(
            "effect {effect_id}: magnitude {:.4} from [{from}], series of {members}, base {base:.4} -> {:.4}",
            entry.magnitude,
            self.value(effect_id)
        )
    }
}

/// Gathers the modifiers of `sp_id` and of the SpEffects it triggers, and folds
/// the rows' shapes (in visiting order) into `shape`.
fn collect(
    regulation: &Regulation,
    sp_id: i32,
    depth: usize,
    seen: &mut HashSet<i32>,
    modifiers: &mut Vec<Modifier>,
    shape: &mut u64,
) {
    let Some(sp) = regulation.sp_effect(sp_id) else {
        fnv(shape, 0xdead);
        return;
    };
    if !seen.insert(sp_id) {
        return;
    }
    fnv(shape, sp.shape);
    modifiers.extend_from_slice(&sp.modifiers);
    if depth < MAX_TRIGGER_DEPTH {
        for &t in &sp.triggers {
            collect(regulation, t, depth + 1, seen, modifiers, shape);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamedata::regulation::{EffectParam, Regulation};
    use crate::gamedata::texts::Texts;

    fn slot(name: &str) -> Slot {
        SP_EFFECT.slot(name)
    }

    /// A 1024-byte row with neutral defaults for the magnitude fields.
    fn blank_row() -> Vec<u8> {
        let mut row = vec![0u8; SP_EFFECT.size()];
        for (name, neutral) in MAGNITUDE_FIELDS {
            if matches!(neutral, Neutral::One) {
                put_f32(&mut row, name, 1.0);
            }
        }
        row
    }

    fn put_f32(row: &mut [u8], name: &str, v: f32) {
        let s = slot(name);
        row[s.offset..s.offset + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn put_i32(row: &mut [u8], name: &str, v: i32) {
        let s = slot(name);
        row[s.offset..s.offset + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// PARAM file with 24-byte row-table entries at 0x40.
    fn param(rows: &[(i32, Vec<u8>)]) -> Vec<u8> {
        let start = 0x40 + rows.len() * 24;
        let mut out = vec![0u8; start];
        out[0x0a..0x0c].copy_from_slice(&(rows.len() as u16).to_le_bytes());
        for (i, (id, row)) in rows.iter().enumerate() {
            let o = 0x40 + i * 24;
            out[o..o + 4].copy_from_slice(&id.to_le_bytes());
            let off = (start + i * row.len()) as i64;
            out[o + 8..o + 16].copy_from_slice(&off.to_le_bytes());
        }
        for (_, row) in rows {
            out.extend_from_slice(row);
        }
        out
    }

    #[test]
    fn layout_matches_the_real_row_size_and_known_offsets() {
        // Real param: 13472 rows of 1024 bytes.
        assert_eq!(SP_EFFECT.size(), 1024);
        assert_eq!(SP_EFFECT.mandatory_size(), 968);
        // The first fields are consecutive 4-byte values.
        assert_eq!(slot("iconId").offset, 0);
        assert_eq!(slot("conditionHp").offset, 4);
        assert_eq!(slot("maxHpRate").offset, 16);
        assert_eq!(slot("magicDamageCutRate").offset, 44);
        assert_eq!(slot("physicsAttackRate").offset, 56);
        assert_eq!(slot("physicsAttackPower").offset, 88);
        // Bitfields pack LSB first into one byte.
        let (a, b) = (slot("effectTargetSelf"), slot("effectTargetFriend"));
        assert_eq!((a.bit, b.bit, a.offset), (0, 1, b.offset));
        assert_eq!(slot("dedupeAccumuTrigger").width, 2);
    }

    #[test]
    fn decodes_synthetic_rows() {
        let mut tier = blank_row();
        put_f32(&mut tier, "physicsAttackRate", 1.06);
        put_f32(&mut tier, "magicDamageCutRate", 0.9);
        put_i32(&mut tier, "addLifeForceStatus", 3);
        put_i32(&mut tier, "cycleOccurrenceSpEffectId", 77);
        put_i32(&mut tier, "iconId", 1234);
        let mut stronger = tier.clone();
        put_f32(&mut stronger, "physicsAttackRate", 1.08);
        put_i32(&mut stronger, "iconId", 999);
        put_i32(&mut stronger, "cycleOccurrenceSpEffectId", 78);
        let mut other = tier.clone();
        put_f32(&mut other, "fireAttackRate", 1.06);
        let mut conditional = tier.clone();
        put_f32(&mut conditional, "conditionHp", 40.0);
        let rows = decode_sp_effects(&param(&[
            (1, tier),
            (2, stronger),
            (3, other),
            (4, conditional),
            (5, blank_row()),
        ]))
        .unwrap();
        let m = |id: i32, field: &str| {
            rows[&id]
                .modifiers
                .iter()
                .find(|m| m.field == field)
                .map(|m| m.value)
        };
        assert_eq!(m(1, "physicsAttackRate"), Some(1.06));
        assert_eq!(m(1, "magicDamageCutRate"), Some(0.9));
        assert_eq!(m(1, "addLifeForceStatus"), Some(3.0));
        assert_eq!(m(2, "physicsAttackRate"), Some(1.08));
        assert_eq!(m(1, "maxHpRate"), None, "neutral fields are skipped");
        assert_eq!(rows[&1].triggers, vec![77]);
        assert_eq!(rows[&2].triggers, vec![78]);
        assert!(rows[&5].modifiers.is_empty() && rows[&5].triggers.is_empty());
        // Tiers differing in magnitude, icon and trigger id share a shape;
        // another active field or another condition does not.
        assert_eq!(rows[&1].shape, rows[&2].shape);
        assert_ne!(rows[&1].shape, rows[&3].shape);
        assert_ne!(rows[&1].shape, rows[&4].shape);
        let p = &rows[&1].modifiers;
        let strength = |f: &str| p.iter().find(|m| m.field == f).unwrap().strength();
        assert!((strength("physicsAttackRate") - 6.0).abs() < 1e-4);
        assert!((strength("magicDamageCutRate") - 10.0).abs() < 1e-4);
        assert_eq!(strength("addLifeForceStatus"), 3.0);
    }

    fn effect(id: i32, passive: i32, compat: i32, lower: bool, shown: i32) -> EffectParam {
        EffectParam {
            id,
            passive_sp_effect_ids: [passive, -1, -1],
            compatibility_id: compat,
            exclusivity_id: -1,
            attach_text_id: id,
            is_strongest_effect: false,
            is_lower_value_stronger: lower,
            is_debuff: false,
            displayed_modifier_value: shown,
            permanent_sp_effect_id: 0,
            allow_heroes: [true; 10],
        }
    }

    fn sp_row(fields: &[(&str, f32)], int_fields: &[(&str, i32)]) -> Vec<u8> {
        let mut row = blank_row();
        for (n, v) in fields {
            put_f32(&mut row, n, *v);
        }
        for (n, v) in int_fields {
            put_i32(&mut row, n, *v);
        }
        row
    }

    #[test]
    fn values_normalise_to_the_base_tier_of_each_series() {
        let sp = decode_sp_effects(&param(&[
            (10, sp_row(&[("physicsAttackRate", 1.04)], &[])),
            (11, sp_row(&[("physicsAttackRate", 1.05)], &[])),
            (12, sp_row(&[("physicsAttackRate", 1.06)], &[])),
            // A different series with the same compatibility id.
            (20, sp_row(&[("fireAttackRate", 1.045)], &[])),
            (21, sp_row(&[("fireAttackRate", 1.065)], &[])),
            // Lower is stronger: 0.9 < 0.85 in strength order reversed.
            (30, sp_row(&[("magicConsumptionRate", 0.9)], &[])),
            (31, sp_row(&[("magicConsumptionRate", 0.8)], &[])),
            (40, sp_row(&[], &[("addLifeForceStatus", 1)])),
            (41, sp_row(&[], &[("addLifeForceStatus", 3)])),
            // Triggered SpEffect carries the magnitude.
            (50, sp_row(&[], &[("cycleOccurrenceSpEffectId", 51)])),
            (51, sp_row(&[], &[("changeHpPoint", -2)])),
            (52, sp_row(&[], &[("cycleOccurrenceSpEffectId", 53)])),
            (53, sp_row(&[], &[("changeHpPoint", -6)])),
            // Pure marker, no magnitude.
            (60, sp_row(&[], &[("stateInfo", 5)])),
        ]))
        .unwrap();
        let effects = vec![
            effect(1, 10, 100, false, 0),
            effect(2, 11, 100, false, 0),
            effect(3, 12, 100, false, 0),
            effect(4, 20, 100, false, 0),
            effect(5, 21, 100, false, 0),
            effect(6, 30, 7, true, -10),
            effect(7, 31, 7, true, -20),
            effect(8, 40, -1, false, 0),
            effect(9, 41, -1, false, 0),
            effect(10, 50, -1, false, 0),
            effect(11, 52, -1, false, 0),
            effect(12, 60, -1, false, 0),
            // Only the displayed value is known; these share a text id.
            effect(13, -1, -1, true, -6),
            effect(14, -1, -1, true, -9),
        ];
        let mut effects = effects;
        effects[12].attach_text_id = 900;
        effects[13].attach_text_id = 900;
        let reg = Regulation::for_tests(effects, sp);
        let v = EffectValues::build(&reg);
        let close = |a: f64, b: f64| (a - b).abs() < 1e-4;
        assert!(close(v.value(1), 1.0) && close(v.value(2), 1.25) && close(v.value(3), 1.5));
        assert!(close(v.magnitude(3).unwrap(), 6.0));
        // The fire series is separate: its base tier is 1.0 again.
        assert!(close(v.value(4), 1.0) && close(v.value(5), 6.5 / 4.5));
        // Lower-is-stronger: the larger reduction has the larger value.
        assert!(close(v.value(6), 1.0) && close(v.value(7), 2.0));
        assert!(close(v.value(8), 1.0) && close(v.value(9), 3.0));
        assert!(close(v.value(10), 1.0) && close(v.value(11), 3.0));
        // No magnitude or unknown effect: fallback.
        assert_eq!(v.magnitude(12), None);
        assert_eq!(v.value(12), 1.0);
        assert_eq!(v.value(999_999), 1.0);
        // Displayed value fallback, normalised by the same series rule.
        assert!(close(v.value(13), 1.0) && close(v.value(14), 1.5));
        let f = v.as_fn();
        assert!(close(f(3), 1.5));
        assert!(v.describe(3).contains("physicsAttackRate=1.06"));
        assert!(v.describe(12).contains("no magnitude"));
    }

    #[test]
    fn ignored_displayed_value_is_not_used() {
        let mut reg = Regulation::for_tests(vec![effect(1, -1, -1, false, 25)], BTreeMap::new());
        assert_eq!(EffectValues::build(&reg).magnitude(1), Some(25.0));
        reg.set_effect_display_for_tests(1, true, true);
        assert_eq!(EffectValues::build(&reg).magnitude(1), None);
    }

    fn real_regulation() -> Option<(Regulation, std::path::PathBuf)> {
        let dir = std::path::PathBuf::from(std::env::var_os("NR_GAME_DIR")?);
        Some((Regulation::open(dir.join("regulation.bin")).unwrap(), dir))
    }

    /// Splits `"Name +2"` into `("Name", 2)`; no suffix is tier 0.
    fn tier_of(name: &str) -> (String, u32) {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        match name.rsplit_once(" +") {
            Some((base, n)) if n.parse::<u32>().is_ok() => (base.to_owned(), n.parse().unwrap()),
            _ => (name, 0),
        }
    }

    #[test]
    fn real_install_tiers_are_monotonic() {
        let Some((reg, dir)) = real_regulation() else {
            eprintln!("NR_GAME_DIR not set, skipping");
            return;
        };
        let texts = Texts::load(&dir).unwrap();
        let values = EffectValues::build(&reg);
        // Physical Attack Up: +2 above +1 above the base tier.
        let (p0, p1, p2) = (7001400, 7001401, 7001402);
        assert!(values.value(p0) < values.value(p1) && values.value(p1) < values.value(p2));
        assert_eq!(values.value(p0), 1.0);
        eprintln!("{}\n{}", values.describe(p1), values.describe(p2));

        // Families named "X", "X +1", ...: with a magnitude on both, the higher
        // tier is never weaker.
        let mut families: BTreeMap<(String, i32), Vec<(u32, u32)>> = BTreeMap::new();
        for e in reg.effects() {
            let Some(name) = texts.effect_name(e.attach_text_id) else {
                continue;
            };
            let (base, tier) = tier_of(name);
            if e.id >= 0 && values.magnitude(e.id as u32).is_some() {
                families
                    .entry((base, e.compatibility_id))
                    .or_default()
                    .push((tier, e.id as u32));
            }
        }
        let (mut checked, mut broken) = (0, 0);
        for ((base, _), mut members) in families {
            members.sort();
            for w in members.windows(2) {
                if w[0].0 == w[1].0 {
                    continue;
                }
                checked += 1;
                if values.magnitude(w[0].1) > values.magnitude(w[1].1) {
                    broken += 1;
                    eprintln!(
                        "non-monotonic: {base}: {} vs {}",
                        values.describe(w[0].1),
                        values.describe(w[1].1)
                    );
                }
            }
        }
        eprintln!("tier pairs checked {checked}, non-monotonic {broken}");
        assert!(checked >= 20);
        assert_eq!(broken, 0);
        // Stat tiers: Vigor +1 < +2 < +3 (named in this regulation only).
        assert!(values.value(7000000) < values.value(7000001));
        assert!(values.value(7000001) < values.value(7000002));
        assert!(values.value(8330600) < values.value(8330601));
        assert!(values.value(8330601) < values.value(8330602));
    }

    /// Report for the maintainer's save: run with `--nocapture`.
    #[test]
    fn real_save_report() {
        use crate::save::{container::Container, profile::Profile};
        let (Some((reg, dir)), Some(save)) = (real_regulation(), std::env::var_os("NR_SAVE"))
        else {
            eprintln!("NR_GAME_DIR / NR_SAVE not set, skipping");
            return;
        };
        let texts = Texts::load(&dir).unwrap();
        let values = EffectValues::build(&reg);
        let container = Container::from_bytes(std::fs::read(&save).unwrap()).unwrap();
        let profile = Profile::parse(container.entry(0).unwrap()).unwrap();
        let ids: std::collections::BTreeSet<u32> = profile
            .relics
            .iter()
            .flat_map(|r| r.effects.iter().chain(&r.curses).flatten().copied())
            .collect();
        let name = |id: u32| {
            reg.effect(id as i32)
                .and_then(|e| texts.effect_name(e.attach_text_id))
                .map(|n| n.split_whitespace().collect::<Vec<_>>().join(" "))
                .unwrap_or_else(|| "?".into())
        };
        let derived: Vec<u32> = ids
            .iter()
            .copied()
            .filter(|i| values.magnitude(*i).is_some())
            .collect();
        let fallback: Vec<u32> = ids
            .iter()
            .copied()
            .filter(|i| values.magnitude(*i).is_none())
            .collect();
        let distinct = |v: &[u32]| v.iter().filter(|i| values.value(**i) != 1.0).count();
        eprintln!(
            "REPORT {} distinct effects: {} with magnitude ({} with value != 1.0), {} fallback 1.0",
            ids.len(),
            derived.len(),
            distinct(&derived),
            fallback.len()
        );
        let varied: Vec<u32> = derived
            .iter()
            .copied()
            .filter(|i| values.value(*i) != 1.0)
            .collect();
        let named = [7000002, 7001402, 7012300, 8330602];
        let sampled = varied.iter().copied().step_by((varied.len() / 6).max(1));
        for id in named
            .into_iter()
            .filter(|i| ids.contains(i))
            .chain(sampled)
            .take(10)
        {
            eprintln!("REPORT derived  {} | {}", name(id), values.describe(id));
        }
        for id in derived.iter().filter(|i| values.value(**i) == 1.0).take(4) {
            eprintln!("REPORT base/solo {} | {}", name(*id), values.describe(*id));
        }
        for id in fallback.iter().take(8) {
            eprintln!("REPORT fallback {} | {}", name(*id), values.describe(*id));
        }
    }

    #[test]
    fn real_install_rows_decode() {
        let Some((reg, _)) = real_regulation() else {
            return;
        };
        // Real rows decode with the computed layout: Physical Attack Up +2.
        let row = reg.sp_effect(7001402).unwrap();
        assert_eq!(row.modifiers.len(), 1);
        assert_eq!(row.modifiers[0].field, "physicsAttackRate");
        assert!((row.modifiers[0].value - 1.06).abs() < 1e-6);
        assert!(reg.sp_effect(7000002).is_some_and(|r| {
            r.modifiers
                .iter()
                .any(|m| m.field == "addLifeForceStatus" && m.value == 3.0)
        }));
    }
}
