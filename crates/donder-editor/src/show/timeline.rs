use super::*;
use SequenceClipArrangement as A;
use SequenceGuiEdit as S;
use std::collections::{BTreeMap, BTreeSet};

fn interval(clip: &Clip) -> Result<(f64, f64)> {
    let Placement::Timed { start, duration } = clip.placement else {
        return Err(invalid("Expected timed clip"));
    };
    Ok((seconds(start), seconds(duration)))
}

fn retime(site: Site, at: f64, len: f64, stretch: bool) -> Result<Edit> {
    Ok(Edit::Retime {
        site,
        start: duration(at)?,
        duration: duration(len)?,
        stretch,
    })
}

impl Show<'_> {
    fn lane(
        &self,
        target: &Link,
        lanes: &[crate::projection::SequenceLane],
        anchor: usize,
    ) -> Result<usize> {
        let name = target.name().ok_or_else(|| invalid("Unknown fixture"))?;
        lanes
            .iter()
            .enumerate()
            .filter(|(_, l)| l.label == name)
            .min_by_key(|(i, _)| i.abs_diff(anchor))
            .map(|(i, _)| i)
            .ok_or_else(|| invalid("No visible lane for this fixture"))
    }
    fn clip_site(&self, id: usize) -> Result<Site> {
        self.site(Some(&GuiMember::Clip { id }))
    }
    fn mark_batch(&self, op: &S, edits: &mut Vec<Edit>) -> Result<SequenceSelection> {
        let mut selected = BTreeSet::new();
        let mut changed = BTreeMap::<usize, MarkCollection>::new();
        let mut take = |id| -> Result<()> {
            if let std::collections::btree_map::Entry::Vacant(entry) = changed.entry(id) {
                entry.insert(by_id(self.marks, id)?.clone());
            }
            Ok(())
        };
        match op {
            S::AddMarks {
                collection_id,
                times_seconds,
            } => {
                take(*collection_id)?;
                let collection = changed.get_mut(collection_id).unwrap();
                for &t in times_seconds {
                    selected.insert((*collection_id, collection.times.len()));
                    collection
                        .times
                        .push(MarkTime(duration(t)?, Duration(0), None));
                }
            }
            S::MoveMarks {
                marks,
                time_delta_seconds,
            } => {
                for m in marks {
                    take(m.collection_id)?;
                    if !selected.insert((m.collection_id, m.index)) {
                        return Err(invalid("Duplicate mark"));
                    }
                }
                for &(id, index) in &selected {
                    let list = &mut changed.get_mut(&id).unwrap().times;
                    let item = list.get_mut(index).ok_or_else(|| invalid("Unknown mark"))?;
                    item.0 = duration(seconds(item.0) + time_delta_seconds)?;
                }
            }
            S::ReassignMarkCollection {
                collection_id,
                index,
                target_collection_id,
            } => {
                take(*collection_id)?;
                take(*target_collection_id)?;
                let list = &mut changed.get_mut(collection_id).unwrap().times;
                if *index >= list.len() {
                    return Err(invalid("Unknown mark"));
                }
                let mark = list.remove(*index);
                let target = changed.get_mut(target_collection_id).unwrap();
                selected.insert((*target_collection_id, target.times.len()));
                target.times.push(mark);
            }
            _ => return Err(invalid("Expected mark edit")),
        }
        // The pre-sort ordinal follows each mark through the stable sort.
        // This also distinguishes simultaneous marks with identical data.
        let mut marks = vec![];
        for (id, mut collection) in changed {
            let mut times: Vec<_> = collection.times.drain(..).enumerate().collect();
            times.sort_by_key(|(_, m)| m.0);
            for (prior, time) in times {
                if selected.contains(&(id, prior)) {
                    marks.push(SequenceMarkRef {
                        collection_id: id,
                        index: collection.times.len(),
                    });
                }
                collection.times.push(time);
            }
            let site = self.site(Some(&GuiMember::Marks { id }))?;
            edits.push(Edit::Put(site, Item::Marks(collection)));
        }
        Ok(SequenceSelection::Marks { marks })
    }

    pub(super) fn timeline(
        &self,
        e: &S,
        edits: &mut Vec<Edit>,
    ) -> Result<Option<SequenceSelection>> {
        match e {
            S::Composition { edit } => self.composition(edit, edits)?,
            S::AddAutomationFor { target } => self.automation(target, edits)?,
            S::Bind { clip, target } => edits.push(self.insert(Item::Binding(
                self.clip(*clip)?.name.0.clone(),
                self.bound(target)?,
            ))),
            S::AddClip {
                target,
                start_seconds,
                duration_seconds,
                content,
            } => {
                let (base, content) = match content {
                    NewClipContent::Automation => (
                        "automation",
                        ClipContent::Automation {
                            curve: InlineCurve::Curve {
                                points: vec![(0., 0.), (1., 1.)],
                            },
                            bindings: vec![],
                        },
                    ),
                    NewClipContent::Effect {
                        effect,
                        scope,
                        initial_color,
                    } => {
                        let (script, params) = self.initial(effect, false, initial_color)?;
                        (
                            effect.object_key.as_str(),
                            ClipContent::Effect {
                                layer: self.local(&self.layer(1)?.name.0),
                                scope: match scope {
                                    SequenceClipScope::PerFixture => Scope::PerFixture,
                                    SequenceClipScope::WholeTarget => Scope::WholeTarget,
                                },
                                effect: script,
                                params,
                            },
                        )
                    }
                };
                let name = fresh(base, |s| {
                    self.clips.iter().any(|c| c.name.0 == s)
                        || edits
                            .iter()
                            .any(|e| matches!(e,Edit::Insert{item:Item::Clip(c),..}if c.name.0==s))
                });
                let placement = Placement::Timed {
                    start: duration(*start_seconds)?,
                    duration: duration(*duration_seconds)?,
                };
                edits.push(self.insert(Item::Clip(Clip {
                    name: Name(name),
                    description: None,
                    target: self.fixture(target.fixture)?,
                    placement,
                    content,
                })));
            }
            S::MoveClips {
                ids,
                time_delta_seconds,
                lane_delta,
                anchor_lane,
            } => {
                let lanes = if *lane_delta == 0 {
                    vec![]
                } else {
                    self.lanes()?
                };
                for &id in ids {
                    let clip = self.clip(id)?;
                    let (at, len) = interval(clip)?;
                    if *lane_delta == 0 {
                        edits.push(retime(
                            self.clip_site(id)?,
                            at + time_delta_seconds,
                            len,
                            true,
                        )?);
                    } else {
                        let destination = self
                            .lane(&clip.target, &lanes, *anchor_lane)?
                            .checked_add_signed(*lane_delta as isize)
                            .ok_or_else(|| invalid("Invalid destination"))?;
                        let mut c = clip.clone();
                        c.target = self.fixture(
                            lanes
                                .get(destination)
                                .ok_or_else(|| invalid("Invalid destination"))?
                                .target
                                .fixture,
                        )?;
                        c.placement = Placement::Timed {
                            start: duration(at + time_delta_seconds)?,
                            duration: duration(len)?,
                        };
                        edits.push(Edit::Put(self.clip_site(id)?, Item::Clip(c)));
                    }
                }
            }
            S::ResizeClips {
                ids,
                edge,
                automation,
                time_delta_seconds: delta,
            } => {
                for &id in ids {
                    let (start, len) = interval(self.clip(id)?)?;
                    let (at, len) = match edge {
                        ResizeEdge::Left => (start + delta, len - delta),
                        ResizeEdge::Right => (start, len + delta),
                    };
                    edits.push(retime(
                        self.clip_site(id)?,
                        at,
                        len,
                        *automation == SequenceAutomationResize::Stretch,
                    )?);
                }
            }
            S::SplitClips { ids, time_seconds } => {
                for &id in ids {
                    let name = fresh(&self.clip(id)?.name.0, |s| {
                        self.clips.iter().any(|c| c.name.0 == s)
                            || edits
                                .iter()
                                .any(|e| matches!(e,Edit::Split{name,..}if name==s))
                    });
                    edits.push(Edit::Split {
                        site: self.clip_site(id)?,
                        at: duration(*time_seconds)?,
                        name,
                    });
                }
            }
            S::DeleteSelection {
                selection: SequenceSelection::Clips { ids },
            } => {
                for &id in ids {
                    edits.push(Edit::Remove(self.clip_site(id)?));
                }
            }
            S::ArrangeClips { ids, arrangement } => self.arrange(ids, arrangement, edits)?,
            S::DeleteSelection {
                selection: SequenceSelection::Marks { marks },
            } => {
                for mark in marks {
                    let site = self.site(Some(&GuiMember::Mark {
                        collection: mark.collection_id,
                        index: mark.index,
                    }))?;
                    edits.push(Edit::Remove(site));
                }
            }
            S::AddMarks { .. } | S::MoveMarks { .. } | S::ReassignMarkCollection { .. } => {
                return self.mark_batch(e, edits).map(Some);
            }
        }
        Ok(match e {
            S::MoveClips { ids, .. } | S::ResizeClips { ids, .. } | S::ArrangeClips { ids, .. } => {
                Some(SequenceSelection::Clips { ids: ids.clone() })
            }
            _ => None,
        })
    }

    fn arrange(&self, ids: &[usize], a: &A, edits: &mut Vec<Edit>) -> Result<()> {
        let lane_list = self.lanes()?;
        let mut lanes = BTreeMap::<usize, Vec<(usize, f64, f64)>>::new();
        for &id in ids {
            let c = self.clip(id)?;
            let (start, len) = interval(c)?;
            lanes
                .entry(self.lane(&c.target, &lane_list, 0)?)
                .or_default()
                .push((id, start, len));
        }
        let mut marks = vec![];
        if let A::QuantizeToMarks { mark_collections } | A::StretchToMarks { mark_collections } = a
        {
            for &id in mark_collections {
                marks.extend(by_id(self.marks, id)?.times.iter().map(|m| seconds(m.0)));
            }
            if marks.is_empty() {
                return Err(invalid("No marks to align to"));
            }
        }
        let nearest = |t: f64| {
            marks
                .iter()
                .copied()
                .min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))
                .ok_or_else(|| invalid("Missing mark"))
        };
        let rows = lanes.len();
        for (ordinal, row) in lanes.values_mut().enumerate() {
            row.sort_by(|a, b| a.1.total_cmp(&b.1));
            let first = row[0].1;
            let last = row[row.len() - 1];
            let average = row.iter().map(|r| r.2).sum::<f64>() / row.len() as f64;
            let mut cursor = first;
            for (i, &(id, start, len)) in row.iter().enumerate() {
                let end = start + len;
                let (at, length) = match *a {
                    A::AlignStarts { reference }
                    | A::AlignEnds { reference }
                    | A::AlignBoth { reference }
                    | A::MatchDuration { reference }
                    | A::MoveStarts { reference }
                    | A::MoveEnds { reference }
                    | A::AlignCenters { reference }
                    | A::StartAfter { reference }
                    | A::EndBefore { reference } => {
                        if id == reference {
                            continue;
                        }
                        let (r, d) = interval(self.clip(reference)?)?;
                        match a {
                            A::AlignStarts { .. } => (r, end - r),
                            A::AlignEnds { .. } => (start, r + d - start),
                            A::AlignBoth { .. } => (r, d),
                            A::MatchDuration { .. } => (start, d),
                            A::MoveStarts { .. } => (r, len),
                            A::MoveEnds { .. } => (r + d - len, len),
                            A::AlignCenters { .. } => (r + (d - len) * 0.5, len),
                            A::StartAfter { .. } => (r + d, len),
                            A::EndBefore { .. } => (r - len, len),
                            _ => unreachable!(),
                        }
                    }
                    A::FillGaps => (
                        start,
                        row.get(i + 1).map_or(len, |n| (n.1 - start).max(len)),
                    ),
                    A::ButtTogether => {
                        let t = cursor;
                        cursor += len;
                        (t, len)
                    }
                    A::DistributeEvenly => (
                        first + (last.1 - first) * i as f64 / (row.len() - 1).max(1) as f64,
                        len,
                    ),
                    A::EqualizeDurations => (start, average),
                    A::Cascade {
                        step_seconds,
                        reverse,
                    } => {
                        let index = if reverse { rows - ordinal - 1 } else { ordinal };
                        (start + index as f64 * step_seconds, len)
                    }
                    A::QuantizeToMarks { .. } => (nearest(start)?, len),
                    A::StretchToMarks { .. } => {
                        let at = nearest(start)?;
                        (at, nearest(end)? - at)
                    }
                };
                edits.push(retime(self.clip_site(id)?, at, length, true)?);
            }
        }
        Ok(())
    }
}
