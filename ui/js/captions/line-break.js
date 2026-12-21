// Where to end a caption line in live text that grows and scrolls. Common subtitling practice:
// keep a short function word with the word it belongs to, start a new line with a conjunction,
// prefer the end of a sentence or a clause.
const list = (...groups) => new Set(groups.join(" ").split(" "));

// glue: a line must not end with it. lead: a good first word of the next line.
const english = {
  glue: list(
    "a an the", "my your his her its our their", "this that these those", "i you he she we they",
    "of to in on at by for from with without about into onto over under between through during before after against around near than as",
    "am is are was were be been do does did have has had can could will would shall should may might must",
    "not no don't doesn't didn't can't won't isn't aren't i'm it's we're you're they're i'll i've",
    "very so too more most every each some any"),
  lead: list("and or but because if when while where which who although though unless until since"),
};
// Russian and Ukrainian share one list: no word here plays another part in the other language,
// and speech with automatic language often mixes them.
const cyrillic = {
  glue: list(
    // Prepositions.
    "в во на с со к ко у о об обо от до из за по под над при про без для через между перед около после кроме",
    "з із зі від біля після крізь поза щодо під між без задля навколо серед",
    // Particles and negation.
    "не ни бы ли же очень самый самая самое самые", "ні би чи дуже най",
    // Pronouns and determiners.
    "я ты он она оно мы вы они мой моя моё мои твой твоя твоё твои наш наша наше наши ваш ваша ваше ваши его её их этот эта это эти тот та те каждый",
    "ти він вона воно ми ви вони мій моє мої твій твоє твої наші ваші його її їх цей ця це ці той ті кожен"),
  lead: list(
    "и а но или что чтобы потому если когда где куда который которая которое которые пока хотя зато поэтому",
    "і й але або що щоб бо якщо коли де куди який яка яке які поки хоча проте тому"),
};
const german = {
  glue: list("der die das den dem des ein eine einen einem einer", "mein dein sein ihr unser euer", "ich du er sie es wir",
    "in im an am auf aus bei mit nach von vom zu zum zur für ohne um über unter durch gegen", "ist sind war hat habe wird kann muss nicht kein keine sehr"),
  lead: list("und oder aber weil dass wenn als ob damit obwohl"),
};
const french = {
  glue: list("le la les l' un une des du de au aux", "mon ma mes ton ta tes son sa ses notre nos votre vos leur leurs ce cet cette ces",
    "je tu il elle on nous vous ils elles", "à en dans sur sous pour par avec sans chez vers entre", "est sont a ont ne très si plus"),
  lead: list("et ou mais car donc que qui quand comme parce lorsque"),
};
const spanish = {
  glue: list("el la los las un una unos unas lo", "mi mis tu tus su sus nuestro nuestra este esta estos estas ese esa", "yo él ella nosotros",
    "de del a al en con sin por para sobre entre hasta desde", "es son está están ha han no muy más"),
  lead: list("y e o u pero porque que si cuando como aunque donde quien"),
};
const byCode = { en: english, de: german, fr: french, es: spanish };
const unknown = { glue: new Set(), lead: new Set() };

function rules(text, language) {
  if (/\p{Script=Cyrillic}/u.test(text)) return cyrillic;
  const code = (language || "auto").toLowerCase().slice(0, 2);
  // Automatic language with Latin letters is English far more often than anything else.
  return code === "au" ? english : byCode[code] || unknown;
}

const bare = word => word.toLowerCase().replace(/’/gu, "'").replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$/gu, "");

// text: everything from the start of the line. fit: index where the browser itself would start
// the next line. from: length already on screen, which must not move. width: measures a string.
// Returns the index of the space to break at, or -1 to leave wrapping to the browser.
export function chooseBreak(text, { from = 0, fit, max, width, language }) {
  const { glue, lead } = rules(text, language);
  let best = -1, lowest = Infinity, complete = false;
  for (let at = text.indexOf(" ", Math.max(1, from)); at >= 0 && at <= fit; at = text.indexOf(" ", at + 1)) {
    const top = text.slice(0, at), rest = text.slice(at + 1);
    if (!rest.trim()) break;
    const upper = width(top), lower = width(rest);
    const both = lower <= max;
    // Costs are shares of the line width. When everything fits, even lines read best.
    // When more lines follow, an unused end of the line is the loss.
    let cost = both ? Math.abs(upper - lower) / max : Math.max(0, 1 - upper / max);
    if (both && !(top.includes(" ") && rest.includes(" "))) cost += .4;
    const last = top.slice(top.lastIndexOf(" ") + 1);
    const next = rest.split(" ", 1)[0];
    if (/[.!?…]["'»”)\]]*$/u.test(last)) cost -= .3;
    else if (/[,;:،、]["'»”)\]]*$/u.test(last)) cost -= .18;
    // Before a conjunction a clause has ended: "see you | but then".
    else if (glue.has(bare(last)) && !lead.has(bare(next))) cost += 1.5;
    else if (lead.has(bare(last))) cost += .6;
    if (lead.has(bare(next))) cost -= .3;
    // A mark set off by a space, as in French, stays on its line. So does an opening bracket.
    if (!bare(next) || /[\p{Ps}\p{Pi}]$/u.test(last)) cost += 1.5;
    if (both && !complete) { complete = true; lowest = Infinity; }
    if (both === complete && cost < lowest) { best = at; lowest = cost; }
  }
  return best;
}
