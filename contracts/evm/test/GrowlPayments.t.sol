// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

import {ContentRegistry} from "../src/ContentRegistry.sol";
import {DisputeManager} from "../src/DisputeManager.sol";
import {DistributionEscrow, SeederShare} from "../src/DistributionEscrow.sol";
import {GrowlPayments} from "../src/GrowlPayments.sol";
import {IERC20} from "../src/IERC20.sol";
import {LicenseManager} from "../src/LicenseManager.sol";
import {PurchaseManager} from "../src/PurchaseManager.sol";

contract MockUSDC is IERC20 {
    mapping(address => uint256) public balanceOf;
    mapping(address => mapping(address => uint256)) public allowance;
    function mint(address to, uint256 amount) external { balanceOf[to] += amount; }
    function approve(address spender, uint256 amount) external { allowance[msg.sender][spender] = amount; }
    function transferFrom(address from, address to, uint256 amount) external returns (bool) {
        require(balanceOf[from] >= amount && allowance[from][msg.sender] >= amount, "funds");
        balanceOf[from] -= amount;
        allowance[from][msg.sender] -= amount;
        balanceOf[to] += amount;
        return true;
    }
    function transfer(address to, uint256 amount) external returns (bool) {
        require(balanceOf[msg.sender] >= amount, "funds");
        balanceOf[msg.sender] -= amount;
        balanceOf[to] += amount;
        return true;
    }
}

interface Vm {
    function prank(address sender) external;
    function expectRevert(bytes4 selector) external;
    function warp(uint256 timestamp) external;
}

contract GrowlPaymentsTest {
    Vm private constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));
    bytes32 private constant PRODUCT = bytes32(uint256(42));
    uint256 private constant PRICE = 100_000_000;

    struct System {
        MockUSDC token;
        ContentRegistry registry;
        LicenseManager licenses;
        DistributionEscrow escrow;
        GrowlPayments payments;
        DisputeManager disputes;
        address author;
        address verifier;
        address arbitrator;
    }

    function _setup() private returns (System memory system) {
        system.token = new MockUSDC();
        system.registry = new ContentRegistry();
        system.licenses = new LicenseManager();
        system.escrow = new DistributionEscrow(address(system.token), 0);
        system.author = address(0x5555);
        system.verifier = address(0x6666);
        system.arbitrator = address(0x7777);
        system.payments = new GrowlPayments(
            address(system.token), address(system.registry), address(system.licenses),
            address(system.escrow), system.verifier
        );
        system.disputes = new DisputeManager(
            address(system.payments), address(system.escrow), address(system.licenses),
            system.arbitrator, 7 days
        );
        system.licenses.setPurchaseManager(address(system.payments));
        system.licenses.setDisputeManager(address(system.disputes));
        system.escrow.setPurchaseManager(address(system.payments));
        system.escrow.setDisputeManager(address(system.disputes));
        vm.prank(system.author);
        system.registry.registerProduct(PRODUCT, bytes32("metadata"), PRICE, 1000, 7);
        system.token.mint(address(this), 1_000_000_000);
        system.token.approve(address(system.payments), type(uint256).max);
    }

    function _pay(System memory system, bytes32 purchaseId) private {
        system.payments.pay(purchaseId, PRODUCT, system.author, PRICE, uint64(block.timestamp + 900));
    }

    function _share(address account, uint64 confirmedBytes) private pure returns (SeederShare memory) {
        return SeederShare({account: account, confirmedBytes: confirmedBytes});
    }

    function _settle(
        System memory system,
        bytes32 id,
        bytes32 root,
        uint64 bytesConfirmed,
        bool completed,
        SeederShare[] memory shares
    ) private {
        vm.prank(system.verifier);
        system.payments.settlePurchase(id, root, 7, bytesConfirmed, completed, shares);
    }

    function testPurchaseSplitAndIndependentBudgets() public {
        System memory system = _setup();
        bytes32 first = bytes32(uint256(1));
        bytes32 second = bytes32(uint256(2));
        _pay(system, first);
        _pay(system, second);
        require(system.token.balanceOf(system.author) == 180_000_000, "two author shares");
        require(system.token.balanceOf(address(system.escrow)) == 20_000_000, "two isolated budgets");
        require(system.escrow.availableBudget(first) == 10_000_000, "first budget");
        require(system.escrow.availableBudget(second) == 10_000_000, "second budget");
        require(system.licenses.verifyLicense(first, address(this), PRODUCT), "license active");
    }

    function testAggregateSettlementPaysThreeSeedersOnce() public {
        System memory system = _setup();
        bytes32 id = bytes32(uint256(1));
        _pay(system, id);
        SeederShare[] memory shares = new SeederShare[](3);
        shares[0] = _share(address(0x8888), 400);
        shares[1] = _share(address(0x9999), 350);
        shares[2] = _share(address(0xaaaa), 250);
        _settle(system, id, bytes32("report"), 1000, true, shares);
        require(system.token.balanceOf(address(0x8888)) == 4_000_000, "first share");
        require(system.token.balanceOf(address(0x9999)) == 3_500_000, "second share");
        require(system.token.balanceOf(address(0xaaaa)) == 2_500_000, "third share");
        require(system.escrow.availableBudget(id) == 0, "fully settled");
        vm.prank(system.verifier);
        vm.expectRevert(PurchaseManager.PurchaseNotPaid.selector);
        system.payments.settlePurchase(id, bytes32("report"), 7, 1000, true, shares);
    }

    function testContractRecomputesAmountsAndRejectsInvalidShares() public {
        System memory system = _setup();
        bytes32 id = bytes32(uint256(1));
        _pay(system, id);
        SeederShare[] memory shares = new SeederShare[](2);
        shares[0] = _share(address(0x8888), 400);
        shares[1] = _share(address(0x9999), 350);
        vm.prank(system.verifier);
        vm.expectRevert(DistributionEscrow.InvalidBatch.selector);
        system.payments.settlePurchase(id, bytes32("report"), 7, 1000, true, shares);
        shares[1] = _share(address(this), 600);
        vm.prank(system.verifier);
        vm.expectRevert(DistributionEscrow.InvalidBatch.selector);
        system.payments.settlePurchase(id, bytes32("report"), 7, 1000, true, shares);
    }

    function testPartialSettlementWaitsAndRefundsUnspentBudget() public {
        System memory system = _setup();
        bytes32 id = bytes32(uint256(1));
        _pay(system, id);
        SeederShare[] memory shares = new SeederShare[](1);
        shares[0] = _share(address(0x8888), 400);
        vm.prank(system.verifier);
        vm.expectRevert(PurchaseManager.DownloadStillActive.selector);
        system.payments.settlePurchase(id, bytes32("partial"), 7, 400, false, shares);
        vm.warp(block.timestamp + 7 days + 1);
        _settle(system, id, bytes32("partial"), 400, false, shares);
        require(system.token.balanceOf(address(0x8888)) == 4_000_000, "40 percent paid");
        require(system.token.balanceOf(address(this)) == 906_000_000, "60 percent refunded");
        require(system.escrow.availableBudget(id) == 0, "closed");
    }

    function testDisputeFreezesAndUpheldReportCancelsBudget() public {
        System memory system = _setup();
        bytes32 id = bytes32(uint256(1));
        _pay(system, id);
        uint256 disputeId = system.disputes.openDispute(id, address(0x8888), bytes32("evidence"));
        SeederShare[] memory shares = new SeederShare[](1);
        shares[0] = _share(address(0x8888), 1000);
        vm.prank(system.verifier);
        vm.expectRevert(DistributionEscrow.PurchaseFrozenError.selector);
        system.payments.settlePurchase(id, bytes32("report"), 7, 1000, true, shares);
        vm.prank(system.arbitrator);
        system.disputes.resolveDispute(disputeId, true);
        require(system.token.balanceOf(address(this)) == 910_000_000, "budget refunded");
        require(system.token.balanceOf(address(0x8888)) == 0, "suspicious seeder unpaid");
        require(system.escrow.availableBudget(id) == 0, "accounted");
    }

    function testRolesAndCancellationAreEnforced() public {
        System memory system = _setup();
        bytes32 id = bytes32(uint256(1));
        _pay(system, id);
        SeederShare[] memory shares = new SeederShare[](1);
        shares[0] = _share(address(0x8888), 1000);
        vm.expectRevert(PurchaseManager.NotTransferVerifier.selector);
        system.payments.settlePurchase(id, bytes32("report"), 7, 1000, true, shares);
        vm.expectRevert(PurchaseManager.DownloadStillActive.selector);
        system.payments.cancelPurchase(id);
        vm.warp(block.timestamp + 7 days + 1);
        system.payments.cancelPurchase(id);
        require(system.token.balanceOf(address(this)) == 910_000_000, "cancel refund");
    }
}
