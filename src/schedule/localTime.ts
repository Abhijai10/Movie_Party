/** Resolve exact local wall time; spring gaps refused, fall folds explicit. */
export function localTimeChoices(date: string, time: string): number[] {
  const input=`${date}T${time}`;
  const wall=Date.parse(input+":00Z");
  if(!Number.isFinite(wall)||new Date(wall).toISOString().slice(0,16)!==input)return [];
  const candidates=[0,-86400000,86400000,-172800000,172800000].map(delta=>wall+new Date(wall+delta).getTimezoneOffset()*60000);
  return [...new Set(candidates)].filter(value=>value-new Date(value).getTimezoneOffset()*60000===wall).sort((a,b)=>a-b);
}
