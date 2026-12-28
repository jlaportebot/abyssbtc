//! Adjacency, degrees and a breadth-first spanning forest of the graph.

/// Parent marker of a component root.
pub(crate) const ROOT: u32 = u32::MAX;

/// Compressed adjacency plus the spanning forest rooted at the lowest id of each component.
#[derive(Debug, Default)]
pub(crate) struct Topology {
    start: Vec<u32>,
    /// `(neighbour, +1 when the edge points away from this node, -1 otherwise)`.
    links: Vec<(u32, i8)>,
    /// Nodes in breadth-first order (parents before children).
    pub(crate) order: Vec<u32>,
    pub(crate) parent: Vec<u32>,
    /// Signed hop distance from the component root (edges point forward in time).
    pub(crate) depth: Vec<i32>,
    /// Number of nodes in each node's subtree, itself included.
    pub(crate) size: Vec<u32>,
}

impl Topology {
    pub(crate) fn build(nodes: usize, src: &[u32], dst: &[u32]) -> Self {
        let mut topo = Self {
            start: vec![0; nodes + 1],
            links: vec![(0, 0); src.len() * 2],
            order: Vec::with_capacity(nodes),
            parent: vec![ROOT; nodes],
            depth: vec![0; nodes],
            size: vec![1; nodes],
        };
        topo.index_links(src, dst);
        topo.span(nodes);
        topo.count_subtrees();
        topo
    }

    pub(crate) fn neighbours(&self, id: usize) -> &[(u32, i8)] {
        &self.links[self.start[id] as usize..self.start[id + 1] as usize]
    }

    pub(crate) fn degree(&self, id: usize) -> u32 {
        self.start[id + 1] - self.start[id]
    }

    fn index_links(&mut self, src: &[u32], dst: &[u32]) {
        for &end in src.iter().chain(dst) {
            self.start[end as usize + 1] += 1;
        }
        for i in 1..self.start.len() {
            self.start[i] += self.start[i - 1];
        }
        let mut next = self.start.clone();
        for (&a, &b) in src.iter().zip(dst) {
            for (from, to, sign) in [(a, b, 1), (b, a, -1)] {
                self.links[next[from as usize] as usize] = (to, sign);
                next[from as usize] += 1;
            }
        }
    }

    fn span(&mut self, nodes: usize) {
        let mut seen = vec![false; nodes];
        let mut head = 0;
        for root in 0..nodes {
            if seen[root] {
                continue;
            }
            seen[root] = true;
            self.order.push(root as u32);
            while head < self.order.len() {
                self.visit(self.order[head] as usize, &mut seen);
                head += 1;
            }
        }
    }

    fn visit(&mut self, id: usize, seen: &mut [bool]) {
        for k in self.start[id] as usize..self.start[id + 1] as usize {
            let (to, sign) = self.links[k];
            let to = to as usize;
            if seen[to] {
                continue;
            }
            seen[to] = true;
            self.parent[to] = id as u32;
            self.depth[to] = self.depth[id] + i32::from(sign);
            self.order.push(to as u32);
        }
    }

    fn count_subtrees(&mut self) {
        for &id in self.order.iter().rev() {
            let parent = self.parent[id as usize];
            if parent != ROOT {
                self.size[parent as usize] += self.size[id as usize];
            }
        }
    }

    /// Children of every node in the spanning forest, in neighbour order.
    pub(crate) fn children(&self) -> Vec<Vec<u32>> {
        let mut children = vec![Vec::new(); self.parent.len()];
        for &id in &self.order {
            let parent = self.parent[id as usize];
            if parent != ROOT {
                children[parent as usize].push(id);
            }
        }
        children
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_components_with_signed_depth_and_subtree_sizes() {
        let topo = Topology::build(5, &[0, 2, 1], &[1, 0, 3]);
        assert_eq!(topo.order, vec![0, 1, 2, 3, 4]);
        assert_eq!(topo.parent, vec![ROOT, 0, 0, 1, ROOT]);
        assert_eq!(topo.depth, vec![0, 1, -1, 2, 0]);
        assert_eq!(topo.size, vec![4, 2, 1, 1, 1]);
        assert_eq!(topo.degree(0), 2);
        assert_eq!(topo.children()[0], vec![1, 2]);
        assert_eq!(topo.neighbours(3), &[(1, -1)]);
    }
}
