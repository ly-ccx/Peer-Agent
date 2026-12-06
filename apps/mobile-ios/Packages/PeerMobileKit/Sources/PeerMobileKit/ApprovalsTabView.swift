import SwiftUI

public struct ApprovalsTabView: View {
    private enum Section: String, CaseIterable, Identifiable {
        case pending = "待处理", questions = "提问", completed = "已完成"
        var id: Self { self }
    }

    let model: MobileModel
    @ViewState private var section: Section = .pending
    @Environment(\.colorScheme) private var scheme

    public var body: some View {
        let approvals = model.state.approvals
        VStack(spacing: 0) {
            ScreenHeader(title: "审批") {
                Menu {
                    ForEach(Section.allCases) { value in Button(value.rawValue) { section = value } }
                } label: {
                    HStack(spacing: 5) {
                        Text(label(approvals))
                        FrostIcon(.chevron, size: 11)
                    }
                }
                .buttonStyle(FrostButton(role: .chip))
            }
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 12) {
                    switch section {
                    case .pending:
                        if approvals.pending.isEmpty { empty("暂无待审批项") }
                        ForEach(approvals.pending) { ticket in ApprovalCard(ticket: ticket, model: model) }
                    case .questions:
                        if approvals.questions.isEmpty { empty("暂无待回复提问") }
                        ForEach(approvals.questions) { question in
                            Button { model.open(question.id) } label: {
                                VStack(alignment: .leading, spacing: 4) {
                                    Text(question.title).font(.subheadline.weight(.semibold))
                                    Text(question.detail).font(.caption)
                                }
                                .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            FrostDivider()
                        }
                    case .completed:
                        if approvals.resolved.isEmpty { empty("暂无处理回执") }
                        ForEach(approvals.resolved) { receipt in
                            VStack(alignment: .leading, spacing: 4) {
                                Text(receipt.alreadyResolved ? "已在其他端处理" : "已处理").font(.subheadline.weight(.semibold))
                                Text("\(model.hostName(receipt.id.host)) · \(receipt.resolvedBy)").font(.caption)
                                Text(receipt.at, style: .relative).font(.caption2)
                            }
                            .foregroundStyle(scheme.frost.soft.color)
                            FrostDivider()
                        }
                    }
                }
                .padding(.horizontal, FrostTheme.gutter)
                .padding(.vertical, 12)
            }
        }
    }

    private func label(_ approvals: ApprovalsTabViewModel) -> String {
        switch section {
        case .pending: "待处理 \(approvals.pending.count) · 已完成 \(approvals.resolved.count)"
        case .questions: "提问 \(approvals.questions.count)"
        case .completed: "已完成 \(approvals.resolved.count)"
        }
    }

    private func empty(_ label: String) -> some View {
        Text(label).font(.subheadline).foregroundStyle(scheme.frost.soft.color)
    }
}

struct ApprovalCard: View {
    let ticket: ApprovalTicket
    let model: MobileModel
    @ViewState private var expanded = false
    @Environment(\.colorScheme) private var scheme

    init(ticket: ApprovalTicket, model: MobileModel, initiallyExpanded: Bool = false) {
        self.ticket = ticket
        self.model = model
        _expanded = ViewState(wrappedValue: initiallyExpanded)
    }

    var body: some View {
        let theme = scheme.frost
        let high = ticket.risk == .high
        let busy = model.pendingApprovals.contains(ticket.id)
        let online = model.isOnline(ticket.id.host)
        let eligible = online && !busy && ticket.expiresAt > Date()
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline) {
                Text(high ? "高危审批 · 须验签" : "\(ticket.risk.rawValue) · \(model.hostName(ticket.id.host))")
                Spacer(minLength: 4)
                Text(ticket.executor ?? (high ? model.hostName(ticket.id.host) : ""))
            }
            .font(.caption.weight(high ? .semibold : .regular))
            .foregroundStyle(high ? theme.dangerInk.color : theme.soft.color)
            Text(ticket.summary).font(.subheadline.weight(.semibold))
            if high {
                Button {
                    expanded.toggle()
                } label: {
                    HStack {
                        Text("风险详情")
                        Spacer()
                        FrostIcon(.chevron).rotationEffect(.degrees(expanded ? 180 : 0))
                    }
                    .frame(minHeight: 44)
                    .contentShape(Rectangle())
                }
                .font(.caption.weight(.semibold))
                .buttonStyle(.plain)
                .disabled(busy)
                if expanded {
                    commandDetail
                    BioSlider(eligible: eligible && ticket.command != nil && ticket.scope != nil, busy: busy) {
                        await model.approve(ticket, choice: .allowOnce, completedSlide: true)
                    }
                    action("拒绝", .deny, role: .normal).disabled(!eligible)
                }
            } else {
                commandDetail
                action("允许一次", .allowOnce, role: .primary).disabled(!eligible)
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 6) { secondaryActions }
                    VStack(spacing: 6) { secondaryActions }
                }
                .disabled(!eligible)
            }
            if !online {
                Text("宿主机离线，连接后可处理").font(.caption).foregroundStyle(theme.soft.color)
            } else if busy {
                Text("等待验签或宿主机回执").font(.caption).foregroundStyle(theme.soft.color)
            }
        }
        .padding(12)
        .background(high ? theme.dangerWash.color : theme.sunken.color, in: .rect(cornerRadius: 11))
    }

    @ViewBuilder private var commandDetail: some View {
        if let detail = ticket.command ?? ticket.scope {
            Text(detail).font(.caption.monospaced()).textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(8)
                .background(scheme.frost.sheet.color, in: .rect(cornerRadius: 8))
            if let scope = ticket.scope, scope != detail {
                Text(scope).font(.caption).foregroundStyle(scheme.frost.soft.color)
            }
        } else if ticket.risk == .high {
            Text("宿主机未提供详细的动作范围。").font(.caption)
        }
    }

    @ViewBuilder private var secondaryActions: some View {
        if ticket.allowsStandingGrant { action("本工作区长期允许", .allowWorkspace, role: .normal) }
        action("拒绝", .deny, role: .normal)
    }

    private func action(_ label: String, _ choice: ApprovalChoice, role: FrostButton.Role) -> some View {
        Button { Task { await model.approve(ticket, choice: choice) } } label: {
            Text(label).frame(maxWidth: .infinity)
        }.buttonStyle(FrostButton(role: role))
    }
}

struct BioSlider: View {
    let eligible: Bool
    let busy: Bool
    let action: () async -> Void
    @ViewState private var slide = ApprovalSlide()
    @ViewState private var hapticStage = 0
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        let theme = scheme.frost
        ViewThatFits(in: .horizontal) {
            Text("向右滑动并通过生物识别确认").font(.caption.weight(.semibold)).hidden()
            Text("向右滑动确认").font(.caption.weight(.semibold)).hidden()
        }
        .padding(.leading, 54).padding(.trailing, 8).padding(.vertical, 16)
        .frame(maxWidth: .infinity, minHeight: 52)
        .overlay {
            GeometryReader { geometry in
                let travel = max(0, geometry.size.width - 52)
                HStack {
                    Spacer(minLength: 50)
                    Text(busy ? "等待验签…" : "向右滑动并通过生物识别确认")
                        .font(.caption.weight(.semibold)).multilineTextAlignment(.center)
                    Spacer(minLength: 8)
                }
                .frame(maxHeight: .infinity)
                FrostIcon(.arrowRight, size: 16)
                    .foregroundStyle(theme.dangerKeycapInk.color)
                    .frame(width: 44, height: 44)
                    .background(theme.dangerKeycap.color, in: .circle)
                    .offset(x: 4 + travel * slide.progress, y: (geometry.size.height - 44) / 2)
                    .gesture(DragGesture(minimumDistance: 0, coordinateSpace: .global)
                        .onChanged { value in
                            guard eligible else { return }
                            slide.move(distance: value.translation.width, travel: travel)
                            hapticStage = Int(slide.progress * 3)
                        }
                        .onEnded { value in
                            if eligible { slide.move(distance: value.translation.width, travel: travel) }
                            submit()
                        })
            }
        }
        .background(theme.sheet.color, in: .capsule)
        .opacity(eligible || busy ? 1 : 0.65)
        .sensoryFeedback(.selection, trigger: hapticStage) { old, new in new > old }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("向右滑动并通过生物识别确认")
        .accessibilityValue("\(Int(slide.progress * 100))%")
        .accessibilityAdjustableAction { direction in
            guard eligible else { return }
            switch direction {
            case .increment:
                if slide.progress == 1 { submit() }
                else { slide.move(distance: slide.progress + 0.25, travel: 1) }
            case .decrement: slide.move(distance: slide.progress - 0.25, travel: 1)
            @unknown default: break
            }
        }
        .onChange(of: eligible) { _, value in if !value && !busy { slide.reset() } }
    }

    private func submit() {
        guard slide.release(isOnline: eligible) else { return }
        Task {
            await action()
            slide.reset()
            hapticStage = 0
        }
    }
}
